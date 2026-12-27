//! Object storage with safe keys, local/memory drivers, and optional signed
//! upload-token helpers. Cloud providers and browser upload endpoints are left
//! to dedicated drivers in later slices.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt};

#[cfg(feature = "opendal")]
mod opendal_storage;
#[cfg(feature = "opendal")]
pub use opendal_storage::OpenDalStorage;

#[cfg(feature = "download-route")]
mod download_route;
#[cfg(feature = "download-route")]
pub use download_route::SignedDownloadHandler;

#[derive(Debug, Clone, PartialEq, Eq)]
/// Storage operation error.
pub struct StorageError {
    message: String,
}

impl StorageError {
    /// Create a storage error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    /// Unsupported driver capability.
    pub fn unsupported(operation: &str) -> Self {
        Self::new(format!("storage operation is not supported: {operation}"))
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for StorageError {}

/// Storage result alias.
pub type StorageResult<T> = Result<T, StorageError>;

/// Object metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    /// Safe object key.
    pub key: String,
    /// Byte length.
    pub size: u64,
}

/// Presigned direct-access request metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresignedRequestInfo {
    /// Signed URL.
    pub url: String,
    /// HTTP method.
    pub method: String,
    /// Required request headers.
    pub headers: Vec<(String, String)>,
}

/// Boxed storage future.
pub type StorageFuture<'a, T> = Pin<Box<dyn Future<Output = StorageResult<T>> + Send + 'a>>;

/// Streaming object bytes.
pub type ByteStream = Pin<Box<dyn Stream<Item = StorageResult<Bytes>> + Send>>;

/// Application-owned storage backend.
pub trait StorageBackend: Send + Sync + 'static {
    /// Write bytes to a key.
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> StorageFuture<'a, ObjectMeta>;
    /// Read bytes from a key.
    fn get<'a>(&'a self, key: &'a str) -> StorageFuture<'a, Bytes>;
    /// Read metadata for a key.
    fn head<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ObjectMeta>;
    /// Delete a key.
    fn delete<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ()>;
    /// List keys with a safe key prefix.
    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<ObjectMeta>>;
    /// Write bytes from a stream.
    fn put_stream<'a>(
        &'a self,
        _key: &'a str,
        _stream: ByteStream,
    ) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move { Err(StorageError::unsupported("streaming put")) })
    }
    /// Read bytes as a stream.
    fn get_stream<'a>(&'a self, _key: &'a str) -> StorageFuture<'a, ByteStream> {
        Box::pin(async move { Err(StorageError::unsupported("streaming get")) })
    }
    /// Create a time-limited download URL.
    fn presign_read<'a>(
        &'a self,
        _key: &'a str,
        _expires: Duration,
    ) -> StorageFuture<'a, PresignedRequestInfo> {
        Box::pin(async move { Err(StorageError::unsupported("presigned download")) })
    }
    /// Create a time-limited upload URL.
    fn presign_write<'a>(
        &'a self,
        _key: &'a str,
        _expires: Duration,
    ) -> StorageFuture<'a, PresignedRequestInfo> {
        Box::pin(async move { Err(StorageError::unsupported("presigned upload")) })
    }
}

/// Cloneable object storage handle.
#[derive(Clone)]
pub struct Storage {
    backend: Arc<dyn StorageBackend>,
}

impl Storage {
    /// Wrap a backend.
    pub fn new(backend: impl StorageBackend) -> Self {
        Self {
            backend: Arc::new(backend),
        }
    }

    /// Create an in-memory storage driver.
    pub fn memory() -> Self {
        Self::new(MemoryStorage::new())
    }

    /// Create a filesystem driver rooted at `root`.
    pub fn local(root: impl Into<PathBuf>) -> StorageResult<Self> {
        Ok(Self::new(LocalStorage::new(root)?))
    }

    /// Write bytes.
    pub async fn put(&self, key: &str, bytes: impl Into<Bytes>) -> StorageResult<ObjectMeta> {
        validate_key(key)?;
        self.backend.put(key, bytes.into()).await
    }

    /// Read bytes.
    pub async fn get(&self, key: &str) -> StorageResult<Bytes> {
        validate_key(key)?;
        self.backend.get(key).await
    }

    /// Read metadata.
    pub async fn head(&self, key: &str) -> StorageResult<ObjectMeta> {
        validate_key(key)?;
        self.backend.head(key).await
    }

    /// Delete an object.
    pub async fn delete(&self, key: &str) -> StorageResult<()> {
        validate_key(key)?;
        self.backend.delete(key).await
    }

    /// List objects under a safe key prefix.
    pub async fn list(&self, prefix: &str) -> StorageResult<Vec<ObjectMeta>> {
        validate_prefix(prefix)?;
        self.backend.list(prefix).await
    }

    /// Stream bytes into an object.
    pub async fn put_stream(
        &self,
        key: &str,
        stream: impl Stream<Item = StorageResult<Bytes>> + Send + 'static,
    ) -> StorageResult<ObjectMeta> {
        validate_key(key)?;
        self.backend.put_stream(key, Box::pin(stream)).await
    }

    /// Stream an object out in chunks.
    pub async fn get_stream(&self, key: &str) -> StorageResult<ByteStream> {
        validate_key(key)?;
        self.backend.get_stream(key).await
    }

    /// Create a time-limited download URL for a provider driver.
    pub async fn presign_read(
        &self,
        key: &str,
        expires: Duration,
    ) -> StorageResult<PresignedRequestInfo> {
        validate_key(key)?;
        self.backend.presign_read(key, expires).await
    }

    /// Create a time-limited upload URL for a provider driver.
    pub async fn presign_write(
        &self,
        key: &str,
        expires: Duration,
    ) -> StorageResult<PresignedRequestInfo> {
        validate_key(key)?;
        self.backend.presign_write(key, expires).await
    }
}

/// In-memory storage driver.
#[derive(Clone, Default)]
pub struct MemoryStorage {
    objects: Arc<Mutex<HashMap<String, Bytes>>>,
}

impl MemoryStorage {
    /// Create an empty driver.
    pub fn new() -> Self {
        Self::default()
    }
}

impl StorageBackend for MemoryStorage {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let mut objects = self
                .objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?;
            if objects.len() >= 100_000 && !objects.contains_key(key) {
                return Err(StorageError::new("memory storage object limit reached"));
            }
            let size = bytes.len() as u64;
            objects.insert(key.to_owned(), bytes);
            Ok(ObjectMeta {
                key: key.to_owned(),
                size,
            })
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> StorageFuture<'a, Bytes> {
        Box::pin(async move {
            self.objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?
                .get(key)
                .cloned()
                .ok_or_else(|| StorageError::new("object not found"))
        })
    }

    fn head<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            self.objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?
                .get(key)
                .map(|bytes| ObjectMeta {
                    key: key.to_owned(),
                    size: bytes.len() as u64,
                })
                .ok_or_else(|| StorageError::new("object not found"))
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ()> {
        Box::pin(async move {
            self.objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?
                .remove(key);
            Ok(())
        })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<ObjectMeta>> {
        Box::pin(async move {
            let objects = self
                .objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?;
            let mut objects = objects
                .iter()
                .filter(|(key, _)| key.starts_with(prefix))
                .map(|(key, bytes)| ObjectMeta {
                    key: key.clone(),
                    size: bytes.len() as u64,
                })
                .collect::<Vec<_>>();
            objects.sort_by(|left, right| left.key.cmp(&right.key));
            Ok(objects)
        })
    }

    fn put_stream<'a>(&'a self, key: &'a str, stream: ByteStream) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let mut stream = stream;
            let mut bytes = bytes::BytesMut::new();
            const MAX_MEMORY_STREAM: usize = 64 * 1024 * 1024;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                if bytes.len().saturating_add(chunk.len()) > MAX_MEMORY_STREAM {
                    return Err(StorageError::new(
                        "memory storage streaming object limit reached",
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            let bytes = bytes.freeze();
            let size = bytes.len() as u64;
            let mut objects = self
                .objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?;
            if objects.len() >= 100_000 && !objects.contains_key(key) {
                return Err(StorageError::new("memory storage object limit reached"));
            }
            objects.insert(key.to_owned(), bytes);
            Ok(ObjectMeta {
                key: key.to_owned(),
                size,
            })
        })
    }

    fn get_stream<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ByteStream> {
        Box::pin(async move {
            let bytes = self
                .objects
                .lock()
                .map_err(|_| StorageError::new("memory storage lock poisoned"))?
                .get(key)
                .cloned()
                .ok_or_else(|| StorageError::new("object not found"))?;
            Ok(Box::pin(futures_util::stream::once(async move { Ok(bytes) })) as ByteStream)
        })
    }
}

/// Filesystem storage driver rooted at a canonical directory.
pub struct LocalStorage {
    root: PathBuf,
}

impl LocalStorage {
    /// Create a filesystem driver, creating the root when needed.
    pub fn new(root: impl Into<PathBuf>) -> StorageResult<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)
            .map_err(|_| StorageError::new("could not create storage root"))?;
        let root = root
            .canonicalize()
            .map_err(|_| StorageError::new("could not canonicalize storage root"))?;
        Ok(Self { root })
    }

    fn path(&self, key: &str) -> StorageResult<PathBuf> {
        validate_key(key)?;
        let path = self.root.join(key);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|_| StorageError::new("could not create storage directory"))?;
            let parent = parent
                .canonicalize()
                .map_err(|_| StorageError::new("could not canonicalize storage directory"))?;
            if !parent.starts_with(&self.root) {
                return Err(StorageError::new("storage key escapes the configured root"));
            }
        }
        Ok(path)
    }
}

impl StorageBackend for LocalStorage {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let path = self.path(key)?;
            tokio::fs::write(&path, &bytes)
                .await
                .map_err(|_| StorageError::new("could not write object"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size: bytes.len() as u64,
            })
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> StorageFuture<'a, Bytes> {
        Box::pin(async move {
            let path = self.root.join(key);
            tokio::fs::read(&path)
                .await
                .map(Bytes::from)
                .map_err(|_| StorageError::new("could not read object"))
        })
    }

    fn head<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let path = self.root.join(key);
            let metadata = tokio::fs::metadata(&path)
                .await
                .map_err(|_| StorageError::new("could not stat object"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size: metadata.len(),
            })
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ()> {
        Box::pin(async move {
            let path = self.root.join(key);
            match tokio::fs::remove_file(&path).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(StorageError::new("could not delete object")),
            }
        })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<ObjectMeta>> {
        Box::pin(async move {
            let root = self.root.clone();
            let prefix = prefix.to_owned();
            tokio::task::spawn_blocking(move || list_local(&root, &prefix))
                .await
                .map_err(|_| StorageError::new("storage listing task failed"))?
        })
    }

    fn put_stream<'a>(
        &'a self,
        key: &'a str,
        mut stream: ByteStream,
    ) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            use tokio::io::AsyncWriteExt;

            let path = self.path(key)?;
            let mut file = tokio::fs::File::create(&path)
                .await
                .map_err(|_| StorageError::new("could not create object"))?;
            let mut size = 0_u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                size = size.saturating_add(chunk.len() as u64);
                file.write_all(&chunk)
                    .await
                    .map_err(|_| StorageError::new("could not write object"))?;
            }
            file.flush()
                .await
                .map_err(|_| StorageError::new("could not flush object"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size,
            })
        })
    }

    fn get_stream<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ByteStream> {
        Box::pin(async move {
            use tokio::io::AsyncReadExt;

            let path = self.root.join(key);
            let file = tokio::fs::File::open(&path)
                .await
                .map_err(|_| StorageError::new("could not open object"))?;
            let stream = futures_util::stream::try_unfold(
                (file, vec![0_u8; 16 * 1024]),
                |(mut file, mut buffer)| async move {
                    let read = file
                        .read(&mut buffer)
                        .await
                        .map_err(|_| StorageError::new("could not read object"))?;
                    if read == 0 {
                        return Ok(None);
                    }
                    Ok(Some((
                        Bytes::copy_from_slice(&buffer[..read]),
                        (file, buffer),
                    )))
                },
            );
            Ok(Box::pin(stream) as ByteStream)
        })
    }
}

fn list_local(root: &Path, prefix: &str) -> StorageResult<Vec<ObjectMeta>> {
    let mut objects = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let entries = std::fs::read_dir(&directory)
            .map_err(|_| StorageError::new("could not read storage directory"))?;
        for entry in entries {
            let entry = entry.map_err(|_| StorageError::new("could not read storage entry"))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|_| StorageError::new("could not read storage entry type"))?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file()
                && let Ok(relative) = path.strip_prefix(root)
            {
                let key = relative
                    .to_str()
                    .ok_or_else(|| StorageError::new("storage key is not UTF-8"))?;
                if key.starts_with(prefix) {
                    objects.push(ObjectMeta {
                        key: key.to_owned(),
                        size: entry
                            .metadata()
                            .map_err(|_| StorageError::new("could not stat object"))?
                            .len(),
                    });
                }
            }
        }
    }
    objects.sort_by(|left, right| left.key.cmp(&right.key));
    Ok(objects)
}

fn validate_key(key: &str) -> StorageResult<()> {
    if key.is_empty() || key.len() > 1024 || key.starts_with('/') || key.ends_with('/') {
        return Err(StorageError::new("storage key is invalid"));
    }
    if key.bytes().any(|byte| byte == 0 || byte == b'\\') {
        return Err(StorageError::new("storage key is invalid"));
    }
    if Path::new(key)
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(StorageError::new(
            "storage key contains an unsafe path component",
        ));
    }
    Ok(())
}

fn validate_prefix(prefix: &str) -> StorageResult<()> {
    if prefix.is_empty() {
        return Ok(());
    }
    if prefix.starts_with('/')
        || prefix.bytes().any(|byte| byte == 0 || byte == b'\\')
        || Path::new(prefix)
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(StorageError::new("storage prefix is invalid"));
    }
    Ok(())
}

/// Signed local-upload token helper.
#[cfg(feature = "signed-upload")]
pub mod signed_upload {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    use crate::{StorageError, StorageResult};

    type HmacSha256 = Hmac<Sha256>;

    /// Sign an upload policy and return a bearer token.
    pub fn sign_upload(
        secret: &[u8],
        key: &str,
        expires_unix: u64,
        max_bytes: u64,
        content_type: &str,
    ) -> String {
        let message = format!("{key}\n{expires_unix}\n{max_bytes}\n{content_type}");
        let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key");
        mac.update(message.as_bytes());
        let bytes = mac.finalize().into_bytes();
        let mut hex = String::with_capacity(bytes.len() * 2);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for byte in bytes {
            hex.push(HEX[(byte >> 4) as usize] as char);
            hex.push(HEX[(byte & 0x0f) as usize] as char);
        }
        format!("{key}|{expires_unix}|{max_bytes}|{content_type}|{hex}")
    }

    /// Verify an upload token and return `(key, expires_unix, max_bytes, content_type)`.
    pub fn verify_upload(secret: &[u8], token: &str) -> StorageResult<(String, u64, u64, String)> {
        let mut parts = token.rsplitn(5, '|');
        let signature = parts
            .next()
            .ok_or_else(|| StorageError::new("upload token is malformed"))?;
        let content_type = parts
            .next()
            .ok_or_else(|| StorageError::new("upload token is malformed"))?;
        let max_bytes = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| StorageError::new("upload token is malformed"))?;
        let expires = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| StorageError::new("upload token is malformed"))?;
        let key = parts
            .next()
            .ok_or_else(|| StorageError::new("upload token is malformed"))?;
        let expected = sign_upload(secret, key, expires, max_bytes, content_type);
        let expected_signature = expected.rsplit('|').next().unwrap_or_default();
        if !constant_time_eq(signature.as_bytes(), expected_signature.as_bytes()) {
            return Err(StorageError::new("upload token signature is invalid"));
        }
        Ok((key.to_owned(), expires, max_bytes, content_type.to_owned()))
    }

    /// Sign a download token bound to key, expiry, and content type.
    pub fn sign_download(
        secret: &[u8],
        key: &str,
        expires_unix: u64,
        content_type: &str,
    ) -> String {
        let message = format!("download\n{key}\n{expires_unix}\n{content_type}");
        let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key");
        mac.update(message.as_bytes());
        let bytes = mac.finalize().into_bytes();
        let mut hex = String::with_capacity(bytes.len() * 2);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        for byte in bytes {
            hex.push(HEX[(byte >> 4) as usize] as char);
            hex.push(HEX[(byte & 0x0f) as usize] as char);
        }
        format!("{key}|{expires_unix}|{content_type}|{hex}")
    }

    /// Verify a download token and return `(key, expires_unix, content_type)`.
    pub fn verify_download(secret: &[u8], token: &str) -> StorageResult<(String, u64, String)> {
        let mut parts = token.rsplitn(4, '|');
        let signature = parts
            .next()
            .ok_or_else(|| StorageError::new("download token is malformed"))?;
        let content_type = parts
            .next()
            .ok_or_else(|| StorageError::new("download token is malformed"))?;
        let expires = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| StorageError::new("download token is malformed"))?;
        let key = parts
            .next()
            .ok_or_else(|| StorageError::new("download token is malformed"))?;
        let expected = sign_download(secret, key, expires, content_type);
        let expected_signature = expected.rsplit('|').next().unwrap_or_default();
        if !constant_time_eq(signature.as_bytes(), expected_signature.as_bytes()) {
            return Err(StorageError::new("download token signature is invalid"));
        }
        Ok((key.to_owned(), expires, content_type.to_owned()))
    }

    fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
        if left.len() != right.len() {
            return false;
        }
        let mut diff = 0_u8;
        for (left, right) in left.iter().zip(right) {
            diff |= left ^ right;
        }
        diff == 0
    }
}

/// Raw HTTP handler for signed direct uploads.
#[cfg(feature = "upload-route")]
pub mod upload_route {
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use rustify::http::StatusCode;
    use rustify::{NoContent, ProblemDetails, RawCtx, RawHandler};

    use crate::Storage;
    use crate::signed_upload::verify_upload;

    /// Future returned by a post-upload processing hook.
    pub type UploadHookFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
    type UploadHook = Arc<dyn Fn(String, u64) -> UploadHookFuture + Send + Sync>;

    /// Raw handler that verifies `x-rustify-upload-token` and stores the body.
    pub struct SignedUploadHandler {
        storage: Storage,
        secret: Vec<u8>,
        on_upload: Option<UploadHook>,
    }

    impl SignedUploadHandler {
        /// Create a handler for an app-owned upload route.
        pub fn new(storage: Storage, secret: impl Into<Vec<u8>>) -> Self {
            Self {
                storage,
                secret: secret.into(),
                on_upload: None,
            }
        }

        /// Run an async post-upload hook, such as enqueueing a job, after a
        /// successful store.
        pub fn with_on_upload<F, Fut>(mut self, hook: F) -> Self
        where
            F: Fn(String, u64) -> Fut + Send + Sync + 'static,
            Fut: Future<Output = ()> + Send + 'static,
        {
            self.on_upload = Some(Arc::new(move |key, size| Box::pin(hook(key, size))));
            self
        }
    }

    impl<S: Send + Sync + 'static> RawHandler<S> for SignedUploadHandler {
        type Response = Result<NoContent, ProblemDetails>;
        type Future = Pin<Box<dyn Future<Output = Self::Response> + Send + 'static>>;

        fn call(&self, ctx: RawCtx<S>) -> Self::Future {
            let storage = self.storage.clone();
            let secret = self.secret.clone();
            let on_upload = self.on_upload.clone();
            Box::pin(async move {
                let token = ctx
                    .request
                    .headers
                    .get("x-rustify-upload-token")
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| problem("missing upload token"))?;
                let (key, expires, max_bytes, content_type) =
                    verify_upload(&secret, token).map_err(|_| problem("invalid upload token"))?;
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                if now > expires {
                    return Err(problem("upload token expired"));
                }
                if ctx.request.body.len() as u64 > max_bytes {
                    return Err(problem("upload body exceeds the signed limit"));
                }
                let actual_type = ctx
                    .request
                    .headers
                    .get("content-type")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                if actual_type != content_type {
                    return Err(problem("upload content type does not match the token"));
                }
                let meta = storage
                    .put(&key, ctx.request.body.clone())
                    .await
                    .map_err(|_| problem("could not store upload"))?;
                if let Some(hook) = on_upload {
                    hook(key, meta.size).await;
                }
                Ok(NoContent)
            })
        }
    }

    fn problem(detail: &str) -> ProblemDetails {
        ProblemDetails::new(StatusCode::BAD_REQUEST, "Bad Request").with_detail(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn memory_round_trip_list_and_key_validation() {
        let storage = Storage::memory();
        storage.put("a/file.txt", "hello").await.expect("put");
        assert_eq!(storage.get("a/file.txt").await.expect("get"), "hello");
        assert_eq!(storage.head("a/file.txt").await.expect("head").size, 5);
        assert_eq!(storage.list("a/").await.expect("list").len(), 1);
        assert!(storage.put("../escape", "x").await.is_err());
        assert!(storage.put("/absolute", "x").await.is_err());
        assert!(storage.get("missing").await.is_err());
        storage.delete("a/file.txt").await.expect("delete");
        assert!(storage.list("").await.expect("list").is_empty());
    }

    #[tokio::test]
    async fn local_driver_writes_reads_lists_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!(
            "rustify-storage-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let storage = Storage::local(&root).expect("local");
        storage.put("dir/one.txt", "one").await.expect("put");
        assert_eq!(storage.get("dir/one.txt").await.expect("get"), "one");
        assert_eq!(storage.list("").await.expect("list").len(), 1);
        assert!(storage.get("../outside").await.is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn streaming_put_and_get_round_trip_memory_and_local() {
        let chunks = || {
            futures_util::stream::iter(vec![
                Ok(Bytes::from_static(b"hello ")),
                Ok(Bytes::from_static(b"stream")),
            ])
        };
        let memory = Storage::memory();
        memory
            .put_stream("dir/stream.txt", chunks())
            .await
            .expect("memory put_stream");
        let mut stream = memory.get_stream("dir/stream.txt").await.expect("stream");
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.expect("chunk"));
        }
        assert_eq!(bytes, b"hello stream");

        let root = std::env::temp_dir().join(format!(
            "rustify-storage-stream-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let local = Storage::local(&root).expect("local");
        local
            .put_stream("dir/stream.txt", chunks())
            .await
            .expect("local put_stream");
        let mut stream = local.get_stream("dir/stream.txt").await.expect("stream");
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.expect("chunk"));
        }
        assert_eq!(bytes, b"hello stream");
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(feature = "signed-upload")]
    #[test]
    fn signed_upload_round_trip_and_tamper_rejection() {
        use signed_upload::{sign_upload, verify_upload};

        let token = sign_upload(b"secret", "uploads/a.txt", 123, 999, "text/plain");
        let (key, expires, max, content_type) = verify_upload(b"secret", &token).expect("verify");
        assert_eq!(key, "uploads/a.txt");
        assert_eq!(expires, 123);
        assert_eq!(max, 999);
        assert_eq!(content_type, "text/plain");
        assert!(verify_upload(b"wrong", &token).is_err());
    }

    #[cfg(feature = "upload-route")]
    #[tokio::test]
    async fn signed_upload_handler_stores_a_valid_direct_upload() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use rustify::App;
        use rustify::testing::TestClient;

        use crate::signed_upload::sign_upload;
        use crate::upload_route::SignedUploadHandler;

        let storage = Storage::memory();
        let hook_calls = Arc::new(AtomicUsize::new(0));
        let hook_counter = Arc::clone(&hook_calls);
        let mut app = App::new(());
        app.post("/uploads")
            .handle_raw(
                SignedUploadHandler::new(storage.clone(), b"secret".to_vec()).with_on_upload(
                    move |_key, _size| {
                        let hook_counter = Arc::clone(&hook_counter);
                        async move {
                            hook_counter.fetch_add(1, Ordering::SeqCst);
                        }
                    },
                ),
            )
            .expect("route");
        let client = TestClient::new(app);
        let token = sign_upload(
            b"secret",
            "uploads/a.txt",
            (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs())
                + 60,
            1024,
            "text/plain",
        );
        let response = client
            .post("/uploads")
            .header("x-rustify-upload-token", &token)
            .header("content-type", "text/plain")
            .body("hello")
            .send()
            .await
            .expect("request");
        assert_eq!(response.status(), 204);
        assert_eq!(storage.get("uploads/a.txt").await.expect("stored"), "hello");
        assert_eq!(hook_calls.load(Ordering::SeqCst), 1);
    }
}
