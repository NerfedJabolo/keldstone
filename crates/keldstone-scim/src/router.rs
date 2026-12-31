//! Mountable SCIM and token-administration routes for a Keldstone application.

use std::sync::Arc;

use keldstone::http::{Method, StatusCode, header};
use keldstone::{App, RawCtx, Response, RouteError};
use keldstone_auth_session::{AuthStore, CurrentUser};
use keldstone_orgs::OrgStore;
use serde_json::{Map, Value, json};

use crate::error::{ScimError, ScimResult, scim_json_response};
use crate::model::{
    SCIM_GROUP_SCHEMA, SCIM_LIST_RESPONSE_SCHEMA, SCIM_RESOURCE_TYPES_SCHEMA, SCIM_SCHEMAS_SCHEMA,
    SCIM_SERVICE_PROVIDER_CONFIG_SCHEMA, SCIM_USER_SCHEMA, ScimGroup, ScimGroupInput,
    ScimGroupPatch, ScimName, ScimUser, ScimUserInput, ScimUserPatch,
};
use crate::service::{ScimService, parse_equality_filter};
use crate::store::ScimStore;

#[derive(Clone)]
struct RouteBase {
    prefix: String,
    base_url: Option<String>,
}

impl RouteBase {
    fn location(&self, resource_path: &str) -> String {
        let base = self
            .base_url
            .as_deref()
            .unwrap_or(self.prefix.as_str())
            .trim_end_matches('/');
        format!("{base}{resource_path}")
    }
}

/// Mountable SCIM 2.0 router.
///
/// The router registers raw routes under `/scim/v2` by default. Every SCIM
/// endpoint, including discovery, requires `Authorization: Bearer <token>`
/// issued by [`ScimService`] for the organization whose resources are being
/// accessed. The application remains responsible for mounting session
/// authentication and [`ScimAdminRouter`] for token administration.
pub struct ScimRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    service: Arc<ScimService<B, O, S>>,
    prefix: String,
    base_url: Option<String>,
}

impl<B, O, S> Clone for ScimRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
            base_url: self.base_url.clone(),
        }
    }
}

#[derive(Clone, Copy)]
enum Endpoint {
    ServiceProviderConfig,
    ResourceTypes,
    Schemas,
    Users,
    User,
    Groups,
    Group,
}

impl<B, O, S> ScimRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    /// Create a router using the default `/scim/v2` prefix.
    pub fn new(service: Arc<ScimService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/scim/v2".to_owned(),
            base_url: None,
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Set the absolute SCIM base URL used in resource `meta.location` and
    /// group member `$ref` values.
    ///
    /// This should include the SCIM base path, for example
    /// `https://api.example.com/scim/v2`. When omitted, locations are relative
    /// to the mount prefix.
    pub fn base_url(mut self, base_url: impl Into<String>) -> Self {
        let base_url = base_url.into();
        let base_url = base_url.trim_end_matches('/');
        self.base_url = (!base_url.is_empty()).then(|| base_url.to_owned());
        self
    }

    /// Borrow the SCIM service.
    pub fn service(&self) -> &Arc<ScimService<B, O, S>> {
        &self.service
    }

    /// Register SCIM routes on an application.
    pub fn mount<A>(&self, app: &mut App<A>) -> Result<(), RouteError>
    where
        A: Send + Sync + 'static,
    {
        let base = RouteBase {
            prefix: self.prefix.clone(),
            base_url: self.base_url.clone(),
        };
        let prefix = self.prefix.clone();

        for (path, endpoint) in [
            (
                format!("{prefix}/ServiceProviderConfig"),
                Endpoint::ServiceProviderConfig,
            ),
            (format!("{prefix}/ResourceTypes"), Endpoint::ResourceTypes),
            (format!("{prefix}/Schemas"), Endpoint::Schemas),
        ] {
            let service = Arc::clone(&self.service);
            let route_base = base.clone();
            app.get(&path).handle_raw(move |ctx: RawCtx<A>| {
                let service = Arc::clone(&service);
                let base = route_base.clone();
                async move { handle_scim(service, base, endpoint, ctx).await }
            })?;
        }

        let users = format!("{prefix}/Users");
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.get(&users).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Users, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.post(&users).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Users, ctx).await }
        })?;

        let user = format!("{prefix}/Users/{{id}}");
        for method in ["get", "put", "patch", "delete"] {
            let service = Arc::clone(&self.service);
            let route_base = base.clone();
            match method {
                "get" => app.get(&user).handle_raw(move |ctx: RawCtx<A>| {
                    let service = Arc::clone(&service);
                    let base = route_base.clone();
                    async move { handle_scim(service, base, Endpoint::User, ctx).await }
                })?,
                "put" => app.put(&user).handle_raw(move |ctx: RawCtx<A>| {
                    let service = Arc::clone(&service);
                    let base = route_base.clone();
                    async move { handle_scim(service, base, Endpoint::User, ctx).await }
                })?,
                "patch" => app.patch(&user).handle_raw(move |ctx: RawCtx<A>| {
                    let service = Arc::clone(&service);
                    let base = route_base.clone();
                    async move { handle_scim(service, base, Endpoint::User, ctx).await }
                })?,
                "delete" => app.delete(&user).handle_raw(move |ctx: RawCtx<A>| {
                    let service = Arc::clone(&service);
                    let base = route_base.clone();
                    async move { handle_scim(service, base, Endpoint::User, ctx).await }
                })?,
                _ => unreachable!(),
            }
        }

        let groups = format!("{prefix}/Groups");
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.get(&groups).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Groups, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.post(&groups).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Groups, ctx).await }
        })?;

        let group = format!("{prefix}/Groups/{{id}}");
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.get(&group).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Group, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.put(&group).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Group, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.patch(&group).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Group, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        let route_base = base.clone();
        app.delete(&group).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            let base = route_base.clone();
            async move { handle_scim(service, base, Endpoint::Group, ctx).await }
        })?;

        Ok(())
    }
}

async fn handle_scim<B, O, S, A>(
    service: Arc<ScimService<B, O, S>>,
    base: RouteBase,
    endpoint: Endpoint,
    ctx: RawCtx<A>,
) -> Result<Response, ScimError>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
    A: Send + Sync + 'static,
{
    let raw_token = bearer_token(&ctx)
        .ok_or_else(|| ScimError::unauthorized("missing SCIM bearer token"))?
        .to_owned();
    let principal = service.authenticate(&raw_token).await?;
    let method = ctx.request.method.clone();

    match endpoint {
        Endpoint::ServiceProviderConfig => {
            let config = service_provider_config(&base, service.config().max_results());
            Ok(scim_json_response(StatusCode::OK, &config))
        }
        Endpoint::ResourceTypes => {
            let resources = resource_types(&base);
            Ok(scim_json_response(StatusCode::OK, &resources))
        }
        Endpoint::Schemas => {
            let resources = schemas(&base);
            Ok(scim_json_response(StatusCode::OK, &resources))
        }
        Endpoint::Users => match method {
            Method::GET => {
                let query = parse_list_query(ctx.request.query.as_deref())?;
                let list = service
                    .list_users(
                        &principal,
                        query.filter.as_deref(),
                        query.start_index,
                        query.count,
                    )
                    .await?;
                let resources = list
                    .resources
                    .iter()
                    .map(|user| user_resource(user, &base))
                    .collect::<Vec<_>>();
                Ok(scim_json_response(
                    StatusCode::OK,
                    &list_resource(
                        list.total_results,
                        list.start_index,
                        list.items_per_page,
                        resources,
                    ),
                ))
            }
            Method::POST => {
                let body = parse_json_body(&ctx)?;
                let input = parse_user_input(&body)?;
                let user = service.create_user(&principal, input).await?;
                let location = base.location(&format!("/Users/{}", user.id));
                Ok(created_response(user_resource(&user, &base), &location))
            }
            _ => Err(ScimError::invalid_syntax("unsupported SCIM method")),
        },
        Endpoint::User => {
            let id = path_param(&ctx, "id")?;
            match method {
                Method::GET => {
                    let user = service.get_user(&principal, &id).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &user_resource(&user, &base),
                    ))
                }
                Method::PUT => {
                    let body = parse_json_body(&ctx)?;
                    let input = parse_user_input(&body)?;
                    let user = service.replace_user(&principal, &id, input).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &user_resource(&user, &base),
                    ))
                }
                Method::PATCH => {
                    let body = parse_json_body(&ctx)?;
                    let operations = parse_user_patch(&body)?;
                    let user = service.patch_user(&principal, &id, &operations).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &user_resource(&user, &base),
                    ))
                }
                Method::DELETE => {
                    service.delete_user(&principal, &id).await?;
                    Ok(Response::empty(StatusCode::NO_CONTENT))
                }
                _ => Err(ScimError::invalid_syntax("unsupported SCIM method")),
            }
        }
        Endpoint::Groups => match method {
            Method::GET => {
                let query = parse_list_query(ctx.request.query.as_deref())?;
                let list = service
                    .list_groups(
                        &principal,
                        query.filter.as_deref(),
                        query.start_index,
                        query.count,
                    )
                    .await?;
                let resources = list
                    .resources
                    .iter()
                    .map(|group| group_resource(group, &base))
                    .collect::<Vec<_>>();
                Ok(scim_json_response(
                    StatusCode::OK,
                    &list_resource(
                        list.total_results,
                        list.start_index,
                        list.items_per_page,
                        resources,
                    ),
                ))
            }
            Method::POST => {
                let body = parse_json_body(&ctx)?;
                let input = parse_group_input(&body)?;
                let group = service.create_group(&principal, input).await?;
                let location = base.location(&format!("/Groups/{}", group.id));
                Ok(created_response(group_resource(&group, &base), &location))
            }
            _ => Err(ScimError::invalid_syntax("unsupported SCIM method")),
        },
        Endpoint::Group => {
            let id = path_param(&ctx, "id")?;
            match method {
                Method::GET => {
                    let group = service.get_group(&principal, &id).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &group_resource(&group, &base),
                    ))
                }
                Method::PUT => {
                    let body = parse_json_body(&ctx)?;
                    let input = parse_group_input(&body)?;
                    let group = service.replace_group(&principal, &id, input).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &group_resource(&group, &base),
                    ))
                }
                Method::PATCH => {
                    let body = parse_json_body(&ctx)?;
                    let operations = parse_group_patch(&body)?;
                    let group = service.patch_group(&principal, &id, &operations).await?;
                    Ok(scim_json_response(
                        StatusCode::OK,
                        &group_resource(&group, &base),
                    ))
                }
                Method::DELETE => {
                    service.delete_group(&principal, &id).await?;
                    Ok(Response::empty(StatusCode::NO_CONTENT))
                }
                _ => Err(ScimError::invalid_syntax("unsupported SCIM method")),
            }
        }
    }
}

fn bearer_token<A>(ctx: &RawCtx<A>) -> Option<&str> {
    let value = ctx.request.headers.get(header::AUTHORIZATION)?;
    let value = std::str::from_utf8(value.as_bytes()).ok()?;
    let (scheme, token) = value.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

fn path_param<A>(ctx: &RawCtx<A>, name: &str) -> ScimResult<String> {
    ctx.request
        .path_param(name)
        .map(str::to_owned)
        .ok_or_else(|| ScimError::not_found("SCIM resource not found"))
}

fn parse_json_body<A>(ctx: &RawCtx<A>) -> ScimResult<Value> {
    if ctx.request.body.is_empty() {
        return Err(ScimError::invalid_syntax("request body is required"));
    }
    serde_json::from_slice(&ctx.request.body)
        .map_err(|_| ScimError::invalid_syntax("request body is not valid JSON"))
}

#[derive(Default)]
struct ListQuery {
    filter: Option<String>,
    start_index: usize,
    count: Option<usize>,
}

fn parse_list_query(query: Option<&str>) -> ScimResult<ListQuery> {
    let mut parsed = ListQuery {
        start_index: 1,
        ..ListQuery::default()
    };
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.to_ascii_lowercase().as_str() {
            "filter" => parsed.filter = Some(value.into_owned()),
            "startindex" => {
                parsed.start_index = value.parse::<usize>().map_err(|_| {
                    ScimError::invalid_value("startIndex must be a positive integer")
                })?;
            }
            "count" => {
                parsed.count = Some(value.parse::<usize>().map_err(|_| {
                    ScimError::invalid_value("count must be a non-negative integer")
                })?);
            }
            _ => {}
        }
    }
    if parsed
        .filter
        .as_deref()
        .is_some_and(|filter| filter.trim().is_empty())
    {
        return Err(ScimError::invalid_filter("filter is empty"));
    }
    Ok(parsed)
}

fn parse_user_input(body: &Value) -> ScimResult<ScimUserInput> {
    let object = body
        .as_object()
        .ok_or_else(|| ScimError::invalid_syntax("SCIM User body must be a JSON object"))?;
    reject_password(object)?;
    let user_name = required_string(object, "userName", "userName is required")?;
    let active = optional_bool(object, "active")?.unwrap_or(true);
    let external_id = optional_string(object, "externalId")?;
    let display_name = optional_string(object, "displayName")?;
    let name = match attribute(object, "name") {
        None | Some(Value::Null) => ScimName::default(),
        Some(value) => parse_name(value)?,
    };
    let email = primary_email(object)?;
    Ok(ScimUserInput {
        user_name,
        email,
        external_id,
        display_name,
        name,
        active,
    })
}

fn parse_group_input(body: &Value) -> ScimResult<ScimGroupInput> {
    let object = body
        .as_object()
        .ok_or_else(|| ScimError::invalid_syntax("SCIM Group body must be a JSON object"))?;
    let display_name = required_string(object, "displayName", "displayName is required")?;
    let external_id = optional_string(object, "externalId")?;
    let members = match attribute(object, "members") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => parse_member_values(value)?,
    };
    Ok(ScimGroupInput {
        display_name,
        external_id,
        members,
    })
}

fn reject_password(object: &Map<String, Value>) -> ScimResult<()> {
    if object
        .iter()
        .any(|(key, value)| key.eq_ignore_ascii_case("password") && !value.is_null())
    {
        return Err(ScimError::invalid_value(
            "SCIM password provisioning is not supported",
        ));
    }
    Ok(())
}

fn attribute<'a>(object: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    object
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value)
}

fn required_string(
    object: &Map<String, Value>,
    key: &str,
    message: &'static str,
) -> ScimResult<String> {
    match attribute(object, key) {
        Some(Value::String(value)) => Ok(value.clone()),
        Some(Value::Null) | None => Err(ScimError::invalid_value(message)),
        Some(_) => Err(ScimError::invalid_value(message)),
    }
}

fn optional_string(object: &Map<String, Value>, key: &str) -> ScimResult<Option<String>> {
    match attribute(object, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ScimError::invalid_value(format!("{key} must be a string"))),
    }
}

fn optional_bool(object: &Map<String, Value>, key: &str) -> ScimResult<Option<bool>> {
    match attribute(object, key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ScimError::invalid_value(format!("{key} must be a boolean"))),
    }
}

fn parse_name(value: &Value) -> ScimResult<ScimName> {
    let object = value
        .as_object()
        .ok_or_else(|| ScimError::invalid_value("name must be an object"))?;
    Ok(ScimName {
        formatted: optional_string(object, "formatted")?,
        given_name: optional_string(object, "givenName")?,
        family_name: optional_string(object, "familyName")?,
    })
}

fn primary_email(object: &Map<String, Value>) -> ScimResult<Option<String>> {
    let Some(emails) = attribute(object, "emails") else {
        return Ok(None);
    };
    if emails.is_null() {
        return Ok(None);
    }
    let emails = emails
        .as_array()
        .ok_or_else(|| ScimError::invalid_value("emails must be an array"))?;
    let mut first = None;
    for email in emails {
        let Some(email) = email.as_object() else {
            return Err(ScimError::invalid_value("each email must be an object"));
        };
        let Some(value) = attribute(email, "value").and_then(Value::as_str) else {
            continue;
        };
        if attribute(email, "primary").and_then(Value::as_bool) == Some(true) {
            return Ok(Some(value.to_owned()));
        }
        if first.is_none() {
            first = Some(value.to_owned());
        }
    }
    Ok(first)
}

fn parse_member_values(value: &Value) -> ScimResult<Vec<String>> {
    let mut values = Vec::new();
    match value {
        Value::Array(items) => {
            for item in items {
                values.push(parse_member_value(item)?);
            }
        }
        other => values.push(parse_member_value(other)?),
    }
    if values.iter().any(|value| value.is_empty()) {
        return Err(ScimError::invalid_value("group member value is required"));
    }
    Ok(values)
}

fn parse_member_value(value: &Value) -> ScimResult<String> {
    match value {
        Value::String(value) => Ok(value.clone()),
        Value::Object(object) => attribute(object, "value")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ScimError::invalid_value("group member value is required")),
        _ => Err(ScimError::invalid_value(
            "group member must be an object with a value",
        )),
    }
}

fn patch_operations(body: &Value) -> ScimResult<&[Value]> {
    let object = body
        .as_object()
        .ok_or_else(|| ScimError::invalid_syntax("SCIM PatchOp body must be a JSON object"))?;
    let operations = attribute(object, "Operations")
        .ok_or_else(|| ScimError::invalid_syntax("PatchOp Operations are required"))?
        .as_array()
        .ok_or_else(|| ScimError::invalid_syntax("PatchOp Operations must be an array"))?;
    Ok(operations)
}

fn parse_user_patch(body: &Value) -> ScimResult<Vec<ScimUserPatch>> {
    let mut operations = Vec::new();
    for operation in patch_operations(body)? {
        let object = operation
            .as_object()
            .ok_or_else(|| ScimError::invalid_syntax("each patch operation must be an object"))?;
        let op = attribute(object, "op")
            .and_then(Value::as_str)
            .ok_or_else(|| ScimError::invalid_syntax("patch op is required"))?
            .to_ascii_lowercase();
        let path = match attribute(object, "path") {
            None | Some(Value::Null) => None,
            Some(Value::String(path)) => Some(path.trim().to_owned()),
            Some(_) => return Err(ScimError::invalid_path("patch path must be a string")),
        };
        let value = attribute(object, "value");
        match (path.as_deref(), op.as_str()) {
            (None, "add" | "replace") => {
                let value = value.ok_or_else(|| {
                    ScimError::invalid_value("patch value is required for a pathless operation")
                })?;
                let object = value.as_object().ok_or_else(|| {
                    ScimError::invalid_value("pathless patch value must be an object")
                })?;
                reject_password(object)?;
                parse_user_patch_object(object, &mut operations)?;
            }
            (None, _) => {
                return Err(ScimError::invalid_path(
                    "a path is required for remove or unsupported patch operations",
                ));
            }
            (Some(path), "add" | "replace") => {
                parse_user_patch_path(path, op.as_str(), value, &mut operations)?;
            }
            (Some(path), "remove") => {
                parse_user_patch_remove(path, &mut operations)?;
            }
            (Some(_), _) => {
                return Err(ScimError::invalid_syntax(
                    "patch op must be add, replace, or remove",
                ));
            }
        }
    }
    Ok(operations)
}

fn parse_user_patch_object(
    object: &Map<String, Value>,
    operations: &mut Vec<ScimUserPatch>,
) -> ScimResult<()> {
    for (key, value) in object {
        match key.to_ascii_lowercase().as_str() {
            "active" => {
                let active = value
                    .as_bool()
                    .ok_or_else(|| ScimError::invalid_value("active must be a boolean"))?;
                operations.push(ScimUserPatch::SetActive(active));
            }
            "displayname" => {
                operations.push(ScimUserPatch::SetDisplayName(optional_patch_string(
                    value, key,
                )?));
            }
            "externalid" => {
                operations.push(ScimUserPatch::SetExternalId(optional_patch_string(
                    value, key,
                )?));
            }
            "username" => {
                let user_name = value
                    .as_str()
                    .ok_or_else(|| ScimError::invalid_value("userName must be a string"))?;
                operations.push(ScimUserPatch::SetUserName(user_name.to_owned()));
            }
            "name" => {
                if value.is_null() {
                    operations.push(ScimUserPatch::SetName(ScimName::default()));
                } else {
                    operations.push(ScimUserPatch::SetName(parse_name(value)?));
                }
            }
            // Unsupported attributes in a pathless object are ignored so
            // clients can send full resource snapshots. Explicit unsupported
            // paths are rejected below.
            _ => {}
        }
    }
    Ok(())
}

fn parse_user_patch_path(
    path: &str,
    op: &str,
    value: Option<&Value>,
    operations: &mut Vec<ScimUserPatch>,
) -> ScimResult<()> {
    let value = value.ok_or_else(|| ScimError::invalid_value("patch value is required"))?;
    match path.to_ascii_lowercase().as_str() {
        "active" => {
            let active = value
                .as_bool()
                .ok_or_else(|| ScimError::invalid_value("active must be a boolean"))?;
            operations.push(ScimUserPatch::SetActive(active));
        }
        "displayname" => operations.push(ScimUserPatch::SetDisplayName(optional_patch_string(
            value,
            "displayName",
        )?)),
        "externalid" => operations.push(ScimUserPatch::SetExternalId(optional_patch_string(
            value,
            "externalId",
        )?)),
        "username" => {
            if op == "add" || op == "replace" {
                let user_name = value
                    .as_str()
                    .ok_or_else(|| ScimError::invalid_value("userName must be a string"))?;
                operations.push(ScimUserPatch::SetUserName(user_name.to_owned()));
            }
        }
        "name" => {
            if value.is_null() {
                operations.push(ScimUserPatch::SetName(ScimName::default()));
            } else {
                operations.push(ScimUserPatch::SetName(parse_name(value)?));
            }
        }
        "name.formatted" => operations.push(ScimUserPatch::SetFormattedName(
            optional_patch_string(value, "name.formatted")?,
        )),
        "name.givenname" => operations.push(ScimUserPatch::SetGivenName(optional_patch_string(
            value,
            "name.givenName",
        )?)),
        "name.familyname" => operations.push(ScimUserPatch::SetFamilyName(optional_patch_string(
            value,
            "name.familyName",
        )?)),
        "password" => {
            return Err(ScimError::invalid_value(
                "SCIM password updates are not supported",
            ));
        }
        _ => {
            return Err(ScimError::invalid_path(format!(
                "PATCH path '{path}' is not supported for SCIM users"
            )));
        }
    }
    Ok(())
}

fn parse_user_patch_remove(path: &str, operations: &mut Vec<ScimUserPatch>) -> ScimResult<()> {
    match path.to_ascii_lowercase().as_str() {
        "displayname" => operations.push(ScimUserPatch::SetDisplayName(None)),
        "externalid" => operations.push(ScimUserPatch::SetExternalId(None)),
        "name" => operations.push(ScimUserPatch::SetName(ScimName::default())),
        "name.formatted" => operations.push(ScimUserPatch::SetFormattedName(None)),
        "name.givenname" => operations.push(ScimUserPatch::SetGivenName(None)),
        "name.familyname" => operations.push(ScimUserPatch::SetFamilyName(None)),
        "active" | "username" | "password" => {
            return Err(ScimError::invalid_path(format!(
                "PATCH path '{path}' cannot be removed"
            )));
        }
        _ => {
            return Err(ScimError::invalid_path(format!(
                "PATCH path '{path}' is not supported for SCIM users"
            )));
        }
    }
    Ok(())
}

fn optional_patch_string(value: &Value, attribute: &str) -> ScimResult<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.clone())),
        _ => Err(ScimError::invalid_value(format!(
            "{attribute} must be a string or null"
        ))),
    }
}

fn parse_group_patch(body: &Value) -> ScimResult<Vec<ScimGroupPatch>> {
    let mut operations = Vec::new();
    for operation in patch_operations(body)? {
        let object = operation
            .as_object()
            .ok_or_else(|| ScimError::invalid_syntax("each patch operation must be an object"))?;
        let op = attribute(object, "op")
            .and_then(Value::as_str)
            .ok_or_else(|| ScimError::invalid_syntax("patch op is required"))?
            .to_ascii_lowercase();
        let path = match attribute(object, "path") {
            None | Some(Value::Null) => None,
            Some(Value::String(path)) => Some(path.trim().to_owned()),
            Some(_) => return Err(ScimError::invalid_path("patch path must be a string")),
        };
        let value = attribute(object, "value");
        match (path.as_deref(), op.as_str()) {
            (None, "add" | "replace") => {
                let value = value.ok_or_else(|| {
                    ScimError::invalid_value("patch value is required for a pathless operation")
                })?;
                let object = value.as_object().ok_or_else(|| {
                    ScimError::invalid_value("pathless patch value must be an object")
                })?;
                parse_group_patch_object(object, op.as_str(), &mut operations)?;
            }
            (None, _) => {
                return Err(ScimError::invalid_path(
                    "a path is required for remove or unsupported patch operations",
                ));
            }
            (Some(path), "add" | "replace") => {
                parse_group_patch_path(path, op.as_str(), value, &mut operations)?;
            }
            (Some(path), "remove") => {
                parse_group_patch_remove(path, value, &mut operations)?;
            }
            (Some(_), _) => {
                return Err(ScimError::invalid_syntax(
                    "patch op must be add, replace, or remove",
                ));
            }
        }
    }
    Ok(operations)
}

fn parse_group_patch_object(
    object: &Map<String, Value>,
    op: &str,
    operations: &mut Vec<ScimGroupPatch>,
) -> ScimResult<()> {
    for (key, value) in object {
        match key.to_ascii_lowercase().as_str() {
            "displayname" => {
                let display_name = value
                    .as_str()
                    .ok_or_else(|| ScimError::invalid_value("displayName must be a string"))?;
                operations.push(ScimGroupPatch::SetDisplayName(display_name.to_owned()));
            }
            "externalid" => {
                operations.push(ScimGroupPatch::SetExternalId(optional_patch_string(
                    value,
                    "externalId",
                )?));
            }
            "members" => {
                let members = parse_member_values(value)?;
                if op == "add" {
                    operations.push(ScimGroupPatch::AddMembers(members));
                } else {
                    operations.push(ScimGroupPatch::ReplaceMembers(members));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_group_patch_path(
    path: &str,
    op: &str,
    value: Option<&Value>,
    operations: &mut Vec<ScimGroupPatch>,
) -> ScimResult<()> {
    let value = value.ok_or_else(|| ScimError::invalid_value("patch value is required"))?;
    match path.to_ascii_lowercase().as_str() {
        "displayname" => {
            let display_name = value
                .as_str()
                .ok_or_else(|| ScimError::invalid_value("displayName must be a string"))?;
            operations.push(ScimGroupPatch::SetDisplayName(display_name.to_owned()));
        }
        "externalid" => operations.push(ScimGroupPatch::SetExternalId(optional_patch_string(
            value,
            "externalId",
        )?)),
        "members" => {
            let members = parse_member_values(value)?;
            if op == "add" {
                operations.push(ScimGroupPatch::AddMembers(members));
            } else {
                operations.push(ScimGroupPatch::ReplaceMembers(members));
            }
        }
        _ => {
            return Err(ScimError::invalid_path(format!(
                "PATCH path '{path}' is not supported for SCIM groups"
            )));
        }
    }
    Ok(())
}

fn parse_group_patch_remove(
    path: &str,
    value: Option<&Value>,
    operations: &mut Vec<ScimGroupPatch>,
) -> ScimResult<()> {
    let lower = path.to_ascii_lowercase();
    if lower == "displayname" {
        return Err(ScimError::invalid_path(
            "displayName cannot be removed from a SCIM group",
        ));
    }
    if lower == "externalid" {
        operations.push(ScimGroupPatch::SetExternalId(None));
        return Ok(());
    }
    if lower == "members" {
        let operation = match value {
            Some(value) => ScimGroupPatch::RemoveMembers(parse_member_values(value)?),
            // A path-only remove of a multi-valued attribute clears all
            // members per RFC 7644 section 3.5.2.2.
            None => ScimGroupPatch::ReplaceMembers(Vec::new()),
        };
        operations.push(operation);
        return Ok(());
    }
    let bracket = path
        .strip_suffix(']')
        .and_then(|path| path.split_once('['))
        .filter(|(attribute, _)| attribute.eq_ignore_ascii_case("members"))
        .map(|(_, inner)| inner);
    if let Some(inner) = bracket {
        let (attribute, member) = parse_equality_filter(inner.trim())?;
        if !attribute.eq_ignore_ascii_case("value") {
            return Err(ScimError::invalid_filter(
                "only members[value eq \"...\"] is supported",
            ));
        }
        operations.push(ScimGroupPatch::RemoveMembers(vec![member]));
        return Ok(());
    }
    Err(ScimError::invalid_path(format!(
        "PATCH path '{path}' is not supported for SCIM groups"
    )))
}

fn user_resource(user: &ScimUser, base: &RouteBase) -> Value {
    let mut resource = Map::new();
    resource.insert("schemas".to_owned(), json!([SCIM_USER_SCHEMA]));
    resource.insert("id".to_owned(), json!(user.id));
    if let Some(external_id) = &user.external_id {
        resource.insert("externalId".to_owned(), json!(external_id));
    }
    resource.insert("userName".to_owned(), json!(user.user_name));
    if user.formatted_name.is_some() || user.given_name.is_some() || user.family_name.is_some() {
        let mut name = Map::new();
        if let Some(formatted) = &user.formatted_name {
            name.insert("formatted".to_owned(), json!(formatted));
        }
        if let Some(given) = &user.given_name {
            name.insert("givenName".to_owned(), json!(given));
        }
        if let Some(family) = &user.family_name {
            name.insert("familyName".to_owned(), json!(family));
        }
        resource.insert("name".to_owned(), Value::Object(name));
    }
    if let Some(display_name) = &user.display_name {
        resource.insert("displayName".to_owned(), json!(display_name));
    }
    resource.insert(
        "emails".to_owned(),
        json!([{"value": user.email, "type": "work", "primary": true}]),
    );
    resource.insert("active".to_owned(), json!(user.active));
    resource.insert(
        "meta".to_owned(),
        meta("User", &format!("/Users/{}", user.id), user, base),
    );
    Value::Object(resource)
}

fn group_resource(group: &ScimGroup, base: &RouteBase) -> Value {
    let mut resource = Map::new();
    resource.insert("schemas".to_owned(), json!([SCIM_GROUP_SCHEMA]));
    resource.insert("id".to_owned(), json!(group.id));
    if let Some(external_id) = &group.external_id {
        resource.insert("externalId".to_owned(), json!(external_id));
    }
    resource.insert("displayName".to_owned(), json!(group.display_name));
    let members = group
        .members
        .iter()
        .map(|member| {
            json!({
                "value": member,
                "$ref": base.location(&format!("/Users/{member}")),
                "type": "User"
            })
        })
        .collect::<Vec<_>>();
    resource.insert("members".to_owned(), Value::Array(members));
    resource.insert(
        "meta".to_owned(),
        json!({
            "resourceType": "Group",
            "created": format_rfc3339(group.created_at),
            "lastModified": format_rfc3339(group.updated_at),
            "location": base.location(&format!("/Groups/{}", group.id))
        }),
    );
    Value::Object(resource)
}

fn meta(resource_type: &str, path: &str, user: &ScimUser, base: &RouteBase) -> Value {
    json!({
        "resourceType": resource_type,
        "created": format_rfc3339(user.created_at),
        "lastModified": format_rfc3339(user.updated_at),
        "location": base.location(path)
    })
}

fn list_resource(
    total_results: usize,
    start_index: usize,
    items_per_page: usize,
    resources: Vec<Value>,
) -> Value {
    json!({
        "schemas": [SCIM_LIST_RESPONSE_SCHEMA],
        "totalResults": total_results,
        "startIndex": start_index,
        "itemsPerPage": items_per_page,
        "Resources": resources
    })
}

fn created_response(body: Value, location: &str) -> Response {
    let mut response = scim_json_response(StatusCode::CREATED, &body);
    if let Ok(value) = header::HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

fn service_provider_config(base: &RouteBase, max_results: usize) -> Value {
    json!({
        "schemas": [SCIM_SERVICE_PROVIDER_CONFIG_SCHEMA],
        "id": "keldstone-scim",
        "documentationUri": "https://docs.rs/keldstone-scim",
        "patch": {"supported": true},
        "bulk": {"supported": false, "maxOperations": 0, "maxPayloadSize": 0},
        "filter": {"supported": true, "maxResults": max_results},
        "changePassword": {"supported": false},
        "sort": {"supported": false},
        "etag": {"supported": false},
        "authenticationSchemes": [{
            "type": "oauthbearertoken",
            "name": "OAuth Bearer Token",
            "description": "Organization-scoped SCIM bearer token",
            "primary": true
        }],
        "meta": {
            "resourceType": "ServiceProviderConfig",
            "location": base.location("/ServiceProviderConfig")
        }
    })
}

fn resource_types(base: &RouteBase) -> Value {
    let resources = vec![
        json!({
            "schemas": [SCIM_RESOURCE_TYPES_SCHEMA],
            "id": "User",
            "name": "User",
            "endpoint": "/Users",
            "description": "SCIM user provisioning",
            "schema": SCIM_USER_SCHEMA,
            "schemaExtensions": [],
            "meta": {
                "resourceType": "ResourceType",
                "location": base.location("/ResourceTypes/User")
            }
        }),
        json!({
            "schemas": [SCIM_RESOURCE_TYPES_SCHEMA],
            "id": "Group",
            "name": "Group",
            "endpoint": "/Groups",
            "description": "SCIM group provisioning",
            "schema": SCIM_GROUP_SCHEMA,
            "schemaExtensions": [],
            "meta": {
                "resourceType": "ResourceType",
                "location": base.location("/ResourceTypes/Group")
            }
        }),
    ];
    list_resource(2, 1, 2, resources)
}

fn schemas(base: &RouteBase) -> Value {
    let resources = vec![
        json!({
            "schemas": [SCIM_SCHEMAS_SCHEMA],
            "id": SCIM_USER_SCHEMA,
            "name": "User",
            "description": "SCIM core user attributes supported by Keldstone SCIM",
            "attributes": [
                {"name": "userName", "type": "string", "multiValued": false, "required": true, "caseExact": false, "mutability": "readWrite", "returned": "default", "uniqueness": "server"},
                {"name": "externalId", "type": "string", "multiValued": false, "required": false, "caseExact": true, "mutability": "readWrite", "returned": "default", "uniqueness": "none"},
                {"name": "name", "type": "complex", "multiValued": false, "required": false, "mutability": "readWrite", "returned": "default", "subAttributes": [
                    {"name": "formatted", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"},
                    {"name": "givenName", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"},
                    {"name": "familyName", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"}
                ]},
                {"name": "displayName", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"},
                {"name": "emails", "type": "complex", "multiValued": true, "required": false, "mutability": "readWrite", "returned": "default", "subAttributes": [
                    {"name": "value", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"},
                    {"name": "type", "type": "string", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"},
                    {"name": "primary", "type": "boolean", "multiValued": false, "required": false, "mutability": "readWrite", "returned": "default"}
                ]},
                {"name": "active", "type": "boolean", "multiValued": false, "required": false, "caseExact": false, "mutability": "readWrite", "returned": "default"}
            ],
            "meta": {
                "resourceType": "Schema",
                "location": base.location(&format!("/Schemas/{SCIM_USER_SCHEMA}"))
            }
        }),
        json!({
            "schemas": [SCIM_SCHEMAS_SCHEMA],
            "id": SCIM_GROUP_SCHEMA,
            "name": "Group",
            "description": "SCIM core group attributes supported by Keldstone SCIM",
            "attributes": [
                {"name": "displayName", "type": "string", "multiValued": false, "required": true, "caseExact": false, "mutability": "readWrite", "returned": "default", "uniqueness": "server"},
                {"name": "externalId", "type": "string", "multiValued": false, "required": false, "caseExact": true, "mutability": "readWrite", "returned": "default"},
                {"name": "members", "type": "complex", "multiValued": true, "required": false, "mutability": "readWrite", "returned": "default", "subAttributes": [
                    {"name": "value", "type": "string", "multiValued": false, "required": true, "caseExact": true, "mutability": "immutable", "returned": "default"},
                    {"name": "$ref", "type": "reference", "multiValued": false, "required": false, "caseExact": false, "mutability": "readOnly", "returned": "default"},
                    {"name": "type", "type": "string", "multiValued": false, "required": false, "caseExact": true, "mutability": "readOnly", "returned": "default"}
                ]}
            ],
            "meta": {
                "resourceType": "Schema",
                "location": base.location(&format!("/Schemas/{SCIM_GROUP_SCHEMA}"))
            }
        }),
    ];
    list_resource(2, 1, 2, resources)
}

fn format_rfc3339(unix_seconds: u64) -> String {
    let days = unix_seconds / 86_400;
    let seconds_of_day = unix_seconds % 86_400;
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

/// Mountable SCIM token administration router.
///
/// Routes require the application's `keldstone-auth-session` [`CurrentUser`]
/// extension (mounted with `AuthLayer`) and check organization owner/admin
/// membership through [`ScimService`]. The default prefix is `/scim/admin`.
pub struct ScimAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    service: Arc<ScimService<B, O, S>>,
    prefix: String,
}

impl<B, O, S> Clone for ScimAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    fn clone(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            prefix: self.prefix.clone(),
        }
    }
}

impl<B, O, S> ScimAdminRouter<B, O, S>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
{
    /// Create a token-administration router with the default `/scim/admin`
    /// prefix.
    pub fn new(service: Arc<ScimService<B, O, S>>) -> Self {
        Self {
            service,
            prefix: "/scim/admin".to_owned(),
        }
    }

    /// Change the route prefix (no trailing slash).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into().trim_end_matches('/').to_owned();
        self
    }

    /// Borrow the SCIM service.
    pub fn service(&self) -> &Arc<ScimService<B, O, S>> {
        &self.service
    }

    /// Register token-administration routes on an application.
    pub fn mount<A>(&self, app: &mut App<A>) -> Result<(), RouteError>
    where
        A: Send + Sync + 'static,
    {
        let prefix = self.prefix.clone();
        let tokens = format!("{prefix}/organizations/{{organization_id}}/tokens");
        let token = format!("{tokens}/{{token_id}}");
        let rotate = format!("{token}/rotate");

        let service = Arc::clone(&self.service);
        app.get(&tokens).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            async move { handle_admin(service, AdminEndpoint::List, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        app.post(&tokens).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            async move { handle_admin(service, AdminEndpoint::Issue, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        app.delete(&token).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            async move { handle_admin(service, AdminEndpoint::Revoke, ctx).await }
        })?;
        let service = Arc::clone(&self.service);
        app.post(&rotate).handle_raw(move |ctx: RawCtx<A>| {
            let service = Arc::clone(&service);
            async move { handle_admin(service, AdminEndpoint::Rotate, ctx).await }
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum AdminEndpoint {
    List,
    Issue,
    Revoke,
    Rotate,
}

async fn handle_admin<B, O, S, A>(
    service: Arc<ScimService<B, O, S>>,
    endpoint: AdminEndpoint,
    ctx: RawCtx<A>,
) -> Result<Response, ScimError>
where
    B: AuthStore,
    O: OrgStore,
    S: ScimStore,
    A: Send + Sync + 'static,
{
    let current = ctx
        .extensions()
        .get::<CurrentUser>()
        .cloned()
        .ok_or_else(|| ScimError::unauthorized("authentication required"))?;
    let actor_id = current.0.id;
    let organization_id = path_param(&ctx, "organization_id")?;
    match endpoint {
        AdminEndpoint::List => {
            let tokens = service.list_tokens(&actor_id, &organization_id).await?;
            Ok(scim_json_response(
                StatusCode::OK,
                &json!({"tokens": tokens}),
            ))
        }
        AdminEndpoint::Issue => {
            let name = if ctx.request.body.is_empty() {
                "SCIM token".to_owned()
            } else {
                let body = parse_json_body(&ctx)?;
                let object = body.as_object().ok_or_else(|| {
                    ScimError::invalid_syntax("SCIM token request body must be a JSON object")
                })?;
                match object.get("name") {
                    None | Some(Value::Null) => "SCIM token".to_owned(),
                    Some(Value::String(name)) => name.clone(),
                    Some(_) => {
                        return Err(ScimError::invalid_value("name must be a string"));
                    }
                }
            };
            let token = service
                .issue_token(&actor_id, &organization_id, &name)
                .await?;
            Ok(scim_json_response(StatusCode::CREATED, &json!(token)))
        }
        AdminEndpoint::Revoke => {
            let token_id = path_param(&ctx, "token_id")?;
            service
                .revoke_token(&actor_id, &organization_id, &token_id)
                .await?;
            Ok(Response::empty(StatusCode::NO_CONTENT))
        }
        AdminEndpoint::Rotate => {
            let token_id = path_param(&ctx, "token_id")?;
            let token = service
                .rotate_token(&actor_id, &organization_id, &token_id)
                .await?;
            Ok(scim_json_response(StatusCode::OK, &json!(token)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_format_as_rfc3339() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn list_queries_decode_filter_and_pagination() {
        let query = parse_list_query(Some(
            "filter=userName%20eq%20%22alice%40example.com%22&startIndex=2&count=5",
        ))
        .expect("query");
        assert_eq!(
            query.filter.as_deref(),
            Some("userName eq \"alice@example.com\"")
        );
        assert_eq!(query.start_index, 2);
        assert_eq!(query.count, Some(5));
        assert!(parse_list_query(Some("startIndex=0")).is_ok());
        assert!(parse_list_query(Some("startIndex=abc")).is_err());
    }
}
