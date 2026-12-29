use rustify::{App, RouteError};

// rustify:module-declarations

/// Register generated routes. `rustify generate` updates the markers below.
pub fn register<S: Send + Sync + 'static>(_app: &mut App<S>) -> Result<(), RouteError> {
    // rustify:registrations
    Ok(())
}
