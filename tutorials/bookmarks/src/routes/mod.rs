use keldstone::{App, RouteError};

// keldstone:module-declarations

/// Register generated routes. `keldstone generate` updates the markers below.
pub fn register<S: Send + Sync + 'static>(_app: &mut App<S>) -> Result<(), RouteError> {
    // keldstone:registrations
    Ok(())
}
