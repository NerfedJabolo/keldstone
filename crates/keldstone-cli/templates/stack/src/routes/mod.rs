use keldstone::{App, RouteError};
use keldstone_stack::AppContext;

// keldstone:module-declarations

/// Register generated routes. `keldstone generate` updates the markers below.
pub fn register<S: Send + Sync + 'static>(
    _app: &mut App<S>,
    _context: &AppContext<()>,
) -> Result<(), RouteError> {
    // keldstone:registrations
    Ok(())
}
