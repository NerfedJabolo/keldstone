//! Optional rendering through the official template crate.

use crate::error::{MailError, MailResult};

/// Render a MiniJinja template to HTML with a serializable context.
pub fn render_template<S>(
    templates: &keldstone_templates::Templates,
    name: &str,
    context: S,
) -> MailResult<String>
where
    S: serde::Serialize,
{
    templates
        .render(name, context)
        .map(|rendered| rendered.0)
        .map_err(|_| MailError::new("mail template rendering failed"))
}
