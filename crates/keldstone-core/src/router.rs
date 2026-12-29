//! Immutable path routing with static, parameter, and catch-all segments.

use std::collections::HashMap;
use std::fmt;

use http::Method;
use smallvec::SmallVec;

/// A parsed route pattern.
///
/// Patterns start with `/`. A segment is one of:
///
/// - a static literal;
/// - `{name}` for one non-empty path segment;
/// - `{*name}` for the remaining path, including `/`, and only as the last
///   segment.
///
/// Parameter names are ASCII identifiers because typed contract field names
/// must match them. A catch-all is matched only when at least one segment is
/// left; `/files/{*path}` matches `/files/` with an empty `path` and does not
/// match `/files`.
#[derive(Debug, Clone)]
pub struct RoutePattern {
    segments: Vec<Segment>,
    params: Vec<String>,
}

#[derive(Debug, Clone)]
enum Segment {
    Static(String),
    Param,
    CatchAll,
}

/// Reasons a route pattern is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatternError {
    /// The pattern is empty or does not begin with `/`.
    MustStartWithSlash,
    /// Routing patterns must be ASCII; percent-encode other bytes.
    NonAscii,
    /// Whitespace, controls, `?`, and `#` are not path-pattern characters.
    InvalidCharacter(char),
    /// A segment contains unmatched or embedded braces.
    InvalidSegment(String),
    /// A parameter name is empty or not an ASCII identifier.
    InvalidParamName(String),
    /// The same parameter name appears more than once.
    DuplicateParam(String),
    /// A catch-all appeared before the last segment.
    CatchAllNotLast,
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MustStartWithSlash => f.write_str("route pattern must start with '/'"),
            Self::NonAscii => f.write_str("route pattern must be ASCII"),
            Self::InvalidCharacter(character) => {
                write!(f, "invalid character {character:?} in route pattern")
            }
            Self::InvalidSegment(segment) => {
                write!(f, "invalid route segment {segment:?}")
            }
            Self::InvalidParamName(name) => {
                write!(f, "invalid path parameter name {name:?}")
            }
            Self::DuplicateParam(name) => {
                write!(f, "duplicate path parameter {name:?}")
            }
            Self::CatchAllNotLast => f.write_str("a catch-all parameter must be the last segment"),
        }
    }
}

impl std::error::Error for PatternError {}

impl RoutePattern {
    /// Parse and validate a route pattern.
    pub fn parse(pattern: &str) -> Result<Self, PatternError> {
        if !pattern.starts_with('/') {
            return Err(PatternError::MustStartWithSlash);
        }
        if !pattern.is_ascii() {
            return Err(PatternError::NonAscii);
        }
        for byte in pattern.bytes() {
            if byte <= b' ' || byte == 0x7f || byte == b'?' || byte == b'#' {
                return Err(PatternError::InvalidCharacter(byte as char));
            }
        }

        if pattern == "/" {
            return Ok(Self {
                segments: Vec::new(),
                params: Vec::new(),
            });
        }

        let raw_segments: Vec<&str> = pattern[1..].split('/').collect();
        let mut segments = Vec::with_capacity(raw_segments.len());
        let mut params = Vec::new();

        for (index, segment) in raw_segments.iter().enumerate() {
            if segment.starts_with('{') && segment.ends_with('}') {
                let inner = &segment[1..segment.len() - 1];
                if let Some(name) = inner.strip_prefix('*') {
                    validate_param_name(name)?;
                    if index + 1 != raw_segments.len() {
                        return Err(PatternError::CatchAllNotLast);
                    }
                    if params.iter().any(|existing| existing == name) {
                        return Err(PatternError::DuplicateParam(name.to_owned()));
                    }
                    params.push(name.to_owned());
                    segments.push(Segment::CatchAll);
                } else {
                    validate_param_name(inner)?;
                    if params.iter().any(|existing| existing == inner) {
                        return Err(PatternError::DuplicateParam(inner.to_owned()));
                    }
                    params.push(inner.to_owned());
                    segments.push(Segment::Param);
                }
            } else if segment.contains('{') || segment.contains('}') {
                return Err(PatternError::InvalidSegment((*segment).to_owned()));
            } else {
                segments.push(Segment::Static((*segment).to_owned()));
            }
        }

        Ok(Self { segments, params })
    }

    /// Parameter names in the order they capture path values.
    ///
    /// A catch-all, if present, is last.
    pub fn params(&self) -> &[String] {
        &self.params
    }

    /// Render this pattern with path parameter values.
    pub fn render<'a, I>(&self, params: I) -> Result<String, RouteRenderError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut values: Vec<(&str, &str)> = Vec::new();
        for (name, value) in params {
            if let Some((_, existing)) = values.iter().find(|(existing, _)| *existing == name) {
                if *existing != value {
                    return Err(RouteRenderError::InvalidValue {
                        parameter: name.to_owned(),
                        reason: "parameter is supplied more than once",
                    });
                }
            } else {
                values.push((name, value));
            }
        }
        for (name, _) in &values {
            if !self.params.iter().any(|parameter| parameter == name) {
                return Err(RouteRenderError::UnknownParameter((*name).to_owned()));
            }
        }
        let mut output = String::new();
        let mut parameter_index = 0;
        for segment in &self.segments {
            match segment {
                Segment::Static(value) => {
                    output.push('/');
                    output.push_str(value);
                }
                Segment::Param => {
                    let name = &self.params[parameter_index];
                    parameter_index += 1;
                    let value = values
                        .iter()
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| *value)
                        .ok_or_else(|| RouteRenderError::MissingParameter(name.clone()))?;
                    if value.is_empty() {
                        return Err(RouteRenderError::InvalidValue {
                            parameter: name.clone(),
                            reason: "path parameter must not be empty",
                        });
                    }
                    output.push('/');
                    encode_segment(value, &mut output);
                }
                Segment::CatchAll => {
                    let name = &self.params[parameter_index];
                    parameter_index += 1;
                    let value = values
                        .iter()
                        .find(|(key, _)| *key == name)
                        .map(|(_, value)| *value)
                        .ok_or_else(|| RouteRenderError::MissingParameter(name.clone()))?;
                    if value.is_empty() {
                        output.push('/');
                        continue;
                    }
                    if value.starts_with('/')
                        || value.ends_with('/')
                        || value.split('/').any(str::is_empty)
                    {
                        return Err(RouteRenderError::InvalidValue {
                            parameter: name.clone(),
                            reason: "catch-all value must be a relative path without empty segments",
                        });
                    }
                    for segment in value.split('/') {
                        output.push('/');
                        encode_segment(segment, &mut output);
                    }
                }
            }
        }
        if output.is_empty() {
            output.push('/');
        }
        Ok(output)
    }
}

/// Failure to render a route pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteRenderError {
    /// A required parameter was not supplied.
    MissingParameter(String),
    /// A supplied parameter is not part of the pattern.
    UnknownParameter(String),
    /// A parameter value cannot be rendered safely.
    InvalidValue {
        /// Parameter name.
        parameter: String,
        /// Reason the value is invalid.
        reason: &'static str,
    },
}

impl fmt::Display for RouteRenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingParameter(parameter) => {
                write!(formatter, "missing path parameter `{parameter}`")
            }
            Self::UnknownParameter(parameter) => {
                write!(formatter, "unknown path parameter `{parameter}`")
            }
            Self::InvalidValue { parameter, reason } => {
                write!(formatter, "invalid path parameter `{parameter}`: {reason}")
            }
        }
    }
}

impl std::error::Error for RouteRenderError {}

fn encode_segment(value: &str, output: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            output.push(byte as char);
        } else {
            output.push('%');
            output.push(HEX[(byte >> 4) as usize] as char);
            output.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
}

fn validate_param_name(name: &str) -> Result<(), PatternError> {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(PatternError::InvalidParamName(name.to_owned()));
    };
    if !(first.is_ascii_alphabetic() || first == '_')
        || !chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(PatternError::InvalidParamName(name.to_owned()));
    }
    Ok(())
}

/// A duplicate method registration at the same structural path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteConflict {
    /// A route for this method and path structure already exists.
    MethodAlreadyRegistered(Method),
}

impl fmt::Display for RouteConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MethodAlreadyRegistered(method) => {
                write!(f, "a route for {method} is already registered at this path")
            }
        }
    }
}

impl std::error::Error for RouteConflict {}

/// Raw path values captured by a route, in pattern order.
pub type CaptureValues<'p> = SmallVec<[&'p str; 4]>;

/// Result of matching a method and path against a router.
#[derive(Debug)]
pub enum RouteMatch<'r, 'p, T> {
    /// An endpoint matched. Captured values are raw path slices; percent
    /// decoding and field mapping belong to the endpoint.
    Found {
        /// The registered value for the resolved method.
        endpoint: &'r T,
        /// Raw captured values in pattern order.
        captures: CaptureValues<'p>,
    },
    /// The path exists, but the method does not. An automatic OPTIONS response
    /// should use this list.
    OptionsAutomatic {
        /// Sorted `Allow` list, including implicit HEAD and OPTIONS.
        allowed: Vec<Method>,
    },
    /// The path exists, but the method is not allowed.
    MethodNotAllowed {
        /// Sorted `Allow` list, including implicit HEAD and OPTIONS.
        allowed: Vec<Method>,
    },
    /// No path matched.
    NotFound,
}

/// Build the `Allow` list for a set of registered methods.
///
/// Adds HEAD when GET is present and adds OPTIONS for automatic OPTIONS
/// handling, then sorts and deduplicates. This is used both for per-path 405
/// and OPTIONS responses and for server-wide `OPTIONS *`.
pub fn expand_allowed_methods(methods: impl IntoIterator<Item = Method>) -> Vec<Method> {
    let mut allowed: Vec<Method> = methods.into_iter().collect();
    let has_get = allowed.contains(&Method::GET);
    let has_head = allowed.contains(&Method::HEAD);
    let has_options = allowed.contains(&Method::OPTIONS);

    if has_get && !has_head {
        allowed.push(Method::HEAD);
    }
    if !has_options {
        allowed.push(Method::OPTIONS);
    }

    allowed.sort_by(|left, right| left.as_str().cmp(right.as_str()));
    allowed.dedup();
    allowed
}

#[derive(Debug)]
struct Node<T> {
    static_children: HashMap<String, Node<T>>,
    param_child: Option<Box<Node<T>>>,
    catch_all_child: Option<Box<Node<T>>>,
    methods: HashMap<Method, T>,
}

impl<T> Default for Node<T> {
    fn default() -> Self {
        Self {
            static_children: HashMap::new(),
            param_child: None,
            catch_all_child: None,
            methods: HashMap::new(),
        }
    }
}

/// A compiled route table.
///
/// Registration happens before serving. Matching does not mutate the router and
/// does not allocate captures for routes with at most four parameters.
#[derive(Debug)]
pub struct Router<T> {
    root: Node<T>,
}

impl<T> Default for Router<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Router<T> {
    /// Create an empty router.
    pub fn new() -> Self {
        Self {
            root: Node::default(),
        }
    }

    /// Register a value for a method and parsed pattern.
    ///
    /// Patterns with the same structural shape share one leaf. Different
    /// parameter names are allowed for different methods; the endpoint owns
    /// its own pattern parameter order. Registering the same method twice at a
    /// leaf is rejected.
    pub fn insert(
        &mut self,
        method: Method,
        pattern: &RoutePattern,
        value: T,
    ) -> Result<(), RouteConflict> {
        let mut node = &mut self.root;
        for segment in &pattern.segments {
            node = match segment {
                Segment::Static(value) => node.static_children.entry(value.clone()).or_default(),
                Segment::Param => &mut **node
                    .param_child
                    .get_or_insert_with(|| Box::new(Node::default())),
                Segment::CatchAll => &mut **node
                    .catch_all_child
                    .get_or_insert_with(|| Box::new(Node::default())),
            };
        }

        if node.methods.contains_key(&method) {
            return Err(RouteConflict::MethodAlreadyRegistered(method));
        }
        node.methods.insert(method, value);
        Ok(())
    }

    /// Match a method and a raw request path.
    ///
    /// Static children take priority over a parameter child, which takes
    /// priority over a catch-all. A higher-priority branch that dead-ends is
    /// backtracked. Once a complete path leaf is found, its method table
    /// decides Found, automatic OPTIONS, or 405; there is no fallback to a
    /// different path shape for a missing method.
    pub fn match_route<'r, 'p>(&'r self, method: &Method, path: &'p str) -> RouteMatch<'r, 'p, T> {
        let rest = if path == "/" {
            None
        } else if path.is_empty() {
            return RouteMatch::NotFound;
        } else if let Some(rest) = path.strip_prefix('/') {
            Some(rest)
        } else {
            return RouteMatch::NotFound;
        };

        let mut captures = CaptureValues::new();
        let Some(node) = find_path(&self.root, rest, &mut captures) else {
            return RouteMatch::NotFound;
        };

        let endpoint = node.methods.get(method).or_else(|| {
            if *method == Method::HEAD {
                node.methods.get(&Method::GET)
            } else {
                None
            }
        });

        if let Some(endpoint) = endpoint {
            return RouteMatch::Found { endpoint, captures };
        }

        let allowed = expand_allowed_methods(node.methods.keys().cloned());
        if *method == Method::OPTIONS {
            RouteMatch::OptionsAutomatic { allowed }
        } else {
            RouteMatch::MethodNotAllowed { allowed }
        }
    }
}

fn find_path<'r, 'p, T>(
    node: &'r Node<T>,
    rest: Option<&'p str>,
    values: &mut CaptureValues<'p>,
) -> Option<&'r Node<T>> {
    let Some(rest) = rest else {
        return (!node.methods.is_empty()).then_some(node);
    };

    let (segment, remaining) = split_first(rest);

    if let Some(child) = node.static_children.get(segment)
        && let Some(found) = find_path(child, remaining, values)
    {
        return Some(found);
    }

    if !segment.is_empty()
        && let Some(child) = node.param_child.as_deref()
    {
        values.push(segment);
        if let Some(found) = find_path(child, remaining, values) {
            return Some(found);
        }
        values.pop();
    }

    if let Some(child) = node.catch_all_child.as_deref() {
        values.push(rest);
        if !child.methods.is_empty() {
            return Some(child);
        }
        values.pop();
    }

    None
}

fn split_first(rest: &str) -> (&str, Option<&str>) {
    match rest.find('/') {
        Some(index) => (&rest[..index], Some(&rest[index + 1..])),
        None => (rest, None),
    }
}

#[cfg(test)]
mod tests;
