//! Official template-engine response helpers.
//!
//! - `askama`: `Askama<T>` turns a compile-time `askama::Template` into an
//!   `IntoResponse` value.
//! - `minijinja`: `Templates` wraps a MiniJinja environment and renders typed
//!   contexts into HTML responses.
//! - `i18n` (feature): `i18n` exposes catalog lookup and `{name}`
//!   interpolation helpers for template handlers without coupling them to an
//!   engine.

use std::fmt;

use http::StatusCode;
use keldstone::{IntoResponse, ProblemDetails, Response};

#[cfg(feature = "assets")]
pub mod assets;
#[cfg(feature = "i18n")]
pub mod i18n;

/// A template rendering failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    message: String,
}

impl TemplateError {
    #[cfg(any(feature = "askama", feature = "minijinja"))]
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for TemplateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for TemplateError {}

impl IntoResponse for TemplateError {
    fn into_response(self) -> Response {
        ProblemDetails::new(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
            .with_detail("template rendering failed")
            .into_response()
    }
}

#[cfg(feature = "askama")]
pub struct Askama<T>(pub T);

#[cfg(feature = "askama")]
impl<T> IntoResponse for Askama<T>
where
    T: askama::Template,
{
    fn into_response(self) -> Response {
        match self.0.render() {
            Ok(rendered) => keldstone::Html(rendered).into_response(),
            Err(error) => TemplateError::new(error.to_string()).into_response(),
        }
    }
}

#[cfg(feature = "minijinja")]
pub struct Templates {
    environment: minijinja::Environment<'static>,
}

#[cfg(feature = "minijinja")]
impl Default for Templates {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "minijinja")]
impl Templates {
    /// Create an empty template environment.
    pub fn new() -> Self {
        Self {
            environment: minijinja::Environment::new(),
        }
    }

    /// Add a template from a static name and source.
    pub fn add_template(
        &mut self,
        name: &'static str,
        source: &'static str,
    ) -> Result<(), TemplateError> {
        self.environment
            .add_template(name, source)
            .map_err(|error| TemplateError::new(error.to_string()))
    }

    /// Render a template with a serializable context.
    pub fn render<S>(
        &self,
        name: &str,
        context: S,
    ) -> Result<keldstone::Html<String>, TemplateError>
    where
        S: serde::Serialize,
    {
        let template = self
            .environment
            .get_template(name)
            .map_err(|error| TemplateError::new(error.to_string()))?;
        let rendered = template
            .render(context)
            .map_err(|error| TemplateError::new(error.to_string()))?;
        Ok(keldstone::Html(rendered))
    }
}

#[cfg(all(test, feature = "askama"))]
mod askama_tests {
    use super::*;
    use http::header;

    #[derive(askama::Template)]
    #[template(source = "<h1>Hello {{ name }}</h1>", ext = "html")]
    struct Page {
        name: &'static str,
    }

    #[test]
    fn askama_renders_an_html_response() {
        let response = Askama(Page { name: "Rust" }).into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(&header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/html"))
        );
        let keldstone::ResponseBody::Full(body) = response.into_body() else {
            panic!("expected full body");
        };
        assert_eq!(body.as_ref(), b"<h1>Hello Rust</h1>");
    }
}

#[cfg(all(test, feature = "minijinja"))]
mod minijinja_tests {
    use super::*;
    use http::header;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Context {
        name: &'static str,
    }

    #[test]
    fn minijinja_renders_an_html_response() {
        let mut templates = Templates::new();
        templates
            .add_template("page", "<h1>Hello {{ name }}</h1>")
            .unwrap();
        let html = templates.render("page", Context { name: "Rust" }).unwrap();
        let response = html.into_response();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(&header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/html"))
        );
        let keldstone::ResponseBody::Full(body) = response.into_body() else {
            panic!("expected full body");
        };
        assert_eq!(body.as_ref(), b"<h1>Hello Rust</h1>");
    }

    #[test]
    fn missing_template_maps_to_a_safe_problem_response() {
        let templates = Templates::new();
        let error = templates.render("missing", ()).unwrap_err();
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let keldstone::ResponseBody::Full(body) = response.into_body() else {
            panic!("expected full body");
        };
        let text = std::str::from_utf8(body.as_ref()).unwrap();
        assert!(text.contains("template rendering failed"));
        assert!(!text.contains("missing"));
    }
}
