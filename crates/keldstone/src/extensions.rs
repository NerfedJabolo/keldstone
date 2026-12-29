//! Request-scoped typed extensions.

use std::any::{Any, TypeId};
use std::collections::HashMap;

/// A request-scoped map of typed values.
///
/// Layers and guards can insert values before the handler runs. An empty map
/// performs no heap allocation.
#[derive(Default)]
pub struct Extensions {
    inner: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Extensions {
    /// Create an empty extension map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a typed value, returning the previous value.
    pub fn insert<T: Send + Sync + 'static>(&mut self, value: T) -> Option<T> {
        self.inner
            .insert(TypeId::of::<T>(), Box::new(value))
            .map(|previous| {
                *previous
                    .downcast::<T>()
                    .expect("extension type id matches its stored value")
            })
    }

    /// Borrow a stored value.
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.inner
            .get(&TypeId::of::<T>())
            .and_then(|value| value.downcast_ref::<T>())
    }

    /// Mutably borrow a stored value.
    pub fn get_mut<T: Send + Sync + 'static>(&mut self) -> Option<&mut T> {
        self.inner
            .get_mut(&TypeId::of::<T>())
            .and_then(|value| value.downcast_mut::<T>())
    }

    /// Remove and return a stored value.
    pub fn remove<T: Send + Sync + 'static>(&mut self) -> Option<T> {
        self.inner.remove(&TypeId::of::<T>()).map(|value| {
            *value
                .downcast::<T>()
                .expect("extension type id matches its stored value")
        })
    }

    /// Whether no values are stored.
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::Extensions;

    #[derive(Debug, PartialEq)]
    struct A(u32);

    #[derive(Debug, PartialEq)]
    struct B(&'static str);

    #[test]
    fn stores_typed_values_without_requiring_clone() {
        let mut extensions = Extensions::new();
        assert!(extensions.is_empty());
        assert_eq!(extensions.insert(A(1)), None);
        assert_eq!(extensions.insert(A(2)), Some(A(1)));
        extensions.insert(B("value"));

        assert_eq!(extensions.get::<A>(), Some(&A(2)));
        assert_eq!(extensions.get::<B>(), Some(&B("value")));
        extensions.get_mut::<A>().unwrap().0 = 3;
        assert_eq!(extensions.remove::<A>(), Some(A(3)));
        assert_eq!(extensions.get::<A>(), None);
    }
}
