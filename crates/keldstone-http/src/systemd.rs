//! Socket activation from systemd (and compatible tooling).
//!
//! This module is available with the `systemd` feature. It wraps the safe
//! [`listenfd`] crate, which validates inherited descriptors and transfers
//! ownership without any `unsafe` code in this workspace. systemd passes the
//! descriptors named by `LISTEN_FDS` starting at descriptor 3 (the listenfd
//! crate also understands its `LISTEN_FDS_FIRST_FD` development extension).
//!
//! Only stream listeners are consumed: TCP listeners and, on Unix with the
//! `uds` feature, Unix-domain stream listeners. UDP sockets and the HTTP/3
//! transport are not part of this activation surface.
//!
//! Calling [`ListenFd::from_env`] consumes the activation environment variables
//! through the listenfd crate, so take every listener from one manager.

use std::io;

use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;

/// A stream listener inherited from socket activation.
pub enum ActivatedListener {
    /// A ready-to-accept TCP listener.
    Tcp(TcpListener),
    /// A ready-to-accept Unix-domain stream listener.
    #[cfg(unix)]
    Unix(UnixListener),
}

impl ActivatedListener {
    /// The TCP listener, if this descriptor is a TCP listener.
    pub fn into_tcp(self) -> Option<TcpListener> {
        match self {
            Self::Tcp(listener) => Some(listener),
            #[cfg(unix)]
            Self::Unix(_) => None,
        }
    }

    /// The Unix-domain listener, if this descriptor is one.
    #[cfg(unix)]
    pub fn into_unix(self) -> Option<UnixListener> {
        match self {
            Self::Tcp(_) => None,
            Self::Unix(listener) => Some(listener),
        }
    }
}

/// A safe view of the descriptors passed by systemd socket activation.
pub struct ListenFd {
    inner: listenfd::ListenFd,
}

impl ListenFd {
    /// Read and consume the socket-activation environment.
    ///
    /// This reports no descriptors when `LISTEN_FDS` is absent or invalid. The
    /// listenfd crate checks `LISTEN_PID` when it is set and treats an absent
    /// or empty value as not set, matching its modified systemd protocol.
    pub fn from_env() -> Self {
        Self {
            inner: listenfd::ListenFd::from_env(),
        }
    }

    /// An empty manager that never returns inherited descriptors.
    pub fn empty() -> Self {
        Self {
            inner: listenfd::ListenFd::empty(),
        }
    }

    /// The number of inherited descriptors. Taking a descriptor does not change
    /// this count.
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether no inherited descriptors are present.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Take the TCP listener at `index`, if it has not been taken.
    ///
    /// The inherited descriptor is validated and converted to a non-blocking
    /// Tokio listener. A descriptor of another socket type returns an error and
    /// remains available to the other typed take methods.
    pub fn take_tcp_listener(&mut self, index: usize) -> io::Result<Option<TcpListener>> {
        match self.inner.take_tcp_listener(index)? {
            Some(listener) => {
                listener.set_nonblocking(true)?;
                TcpListener::from_std(listener).map(Some)
            }
            None => Ok(None),
        }
    }

    /// Take the Unix-domain stream listener at `index`, if it has not been
    /// taken.
    ///
    /// The inherited descriptor is validated and converted to a non-blocking
    /// Tokio listener. A descriptor of another socket type returns an error and
    /// remains available to the other typed take methods.
    #[cfg(unix)]
    pub fn take_unix_listener(&mut self, index: usize) -> io::Result<Option<UnixListener>> {
        match self.inner.take_unix_listener(index)? {
            Some(listener) => {
                listener.set_nonblocking(true)?;
                UnixListener::from_std(listener).map(Some)
            }
            None => Ok(None),
        }
    }

    /// Take whichever supported stream listener is at `index`.
    ///
    /// TCP is tried first, then the Unix-domain stream type on Unix. If the
    /// descriptor is neither, an `InvalidInput` error is returned and the
    /// descriptor remains available (for example for a future typed take).
    pub fn take_listener(&mut self, index: usize) -> io::Result<Option<ActivatedListener>> {
        match self.inner.take_tcp_listener(index) {
            Ok(Some(listener)) => {
                listener.set_nonblocking(true)?;
                TcpListener::from_std(listener)
                    .map(|listener| Some(ActivatedListener::Tcp(listener)))
            }
            Ok(None) => Ok(None),
            Err(tcp_error) => {
                #[cfg(unix)]
                {
                    match self.inner.take_unix_listener(index) {
                        Ok(Some(listener)) => {
                            listener.set_nonblocking(true)?;
                            UnixListener::from_std(listener)
                                .map(|listener| Some(ActivatedListener::Unix(listener)))
                        }
                        Ok(None) => Ok(None),
                        Err(unix_error) => Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "inherited descriptor {index} is neither a TCP listener nor a \
                                 Unix-domain stream listener (TCP: {tcp_error}; Unix: {unix_error})"
                            ),
                        )),
                    }
                }
                #[cfg(not(unix))]
                {
                    Err(tcp_error)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ListenFd;

    #[test]
    fn empty_manager_has_no_descriptors() {
        let mut listeners = ListenFd::empty();
        assert!(listeners.is_empty());
        assert_eq!(listeners.len(), 0);
        assert!(listeners.take_listener(0).unwrap().is_none());
    }
}
