use rustify::{App, RouteError};
use rustify_stack::AppContext;

// rustify:module-declarations

/// Register generated routes. `rustify generate` updates the markers below.
pub fn register<S: Send + Sync + 'static>(
    _app: &mut App<S>,
    _context: &AppContext<()>,
) -> Result<(), RouteError> {
    // rustify:registrations
    Ok(())
}
