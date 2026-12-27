//! Generic OpenDAL-backed object storage with streaming and presigned access.

use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use opendal::{Entry, ErrorKind, Operator};

use crate::{
    ByteStream, ObjectMeta, PresignedRequestInfo, StorageBackend, StorageError, StorageFuture,
    StorageResult,
};

/// OpenDAL-backed storage for S3, GCS, Azure Blob, and other services.
pub struct OpenDalStorage {
    operator: Operator,
}

impl OpenDalStorage {
    /// Wrap any configured OpenDAL operator.
    pub fn new(operator: Operator) -> Self {
        Self { operator }
    }

    fn from_builder<B: opendal::Builder>(builder: B) -> StorageResult<Self> {
        let operator = Operator::new(builder)
            .map_err(|_| StorageError::new("could not build OpenDAL operator"))?
            .finish();
        Ok(Self::new(operator))
    }

    /// In-memory OpenDAL driver useful for tests.
    pub fn memory() -> StorageResult<Self> {
        Self::from_builder(opendal::services::Memory::default())
    }

    /// Configure an S3-compatible driver.
    #[cfg(feature = "opendal-cloud")]
    pub fn s3(
        bucket: &str,
        region: &str,
        access_key_id: &str,
        secret_access_key: &str,
        endpoint: Option<&str>,
    ) -> StorageResult<Self> {
        let mut builder = opendal::services::S3::default()
            .bucket(bucket)
            .region(region)
            .access_key_id(access_key_id)
            .secret_access_key(secret_access_key);
        if let Some(endpoint) = endpoint {
            builder = builder.endpoint(endpoint);
        }
        Self::from_builder(builder)
    }

    /// Configure a Google Cloud Storage driver.
    #[cfg(feature = "opendal-cloud")]
    pub fn gcs(bucket: &str, credential: &str) -> StorageResult<Self> {
        Self::from_builder(
            opendal::services::Gcs::default()
                .bucket(bucket)
                .credential(credential),
        )
    }

    /// Configure an Azure Blob Storage driver.
    #[cfg(feature = "opendal-cloud")]
    pub fn azblob(
        container: &str,
        account_name: &str,
        account_key: &str,
        endpoint: Option<&str>,
    ) -> StorageResult<Self> {
        let mut builder = opendal::services::Azblob::default()
            .container(container)
            .account_name(account_name)
            .account_key(account_key);
        if let Some(endpoint) = endpoint {
            builder = builder.endpoint(endpoint);
        }
        Self::from_builder(builder)
    }
}

fn map_error(operation: &str) -> impl FnOnce(opendal::Error) -> StorageError + '_ {
    move |_| StorageError::new(format!("OpenDAL {operation} failed"))
}

fn entry_meta(entry: &Entry) -> ObjectMeta {
    ObjectMeta {
        key: entry.path().trim_start_matches('/').to_owned(),
        size: entry.metadata().content_length(),
    }
}

fn presigned(request: opendal::raw::PresignedRequest) -> PresignedRequestInfo {
    let headers = request
        .header()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.to_string(), value.to_owned()))
        })
        .collect();
    PresignedRequestInfo {
        url: request.uri().to_string(),
        method: request.method().as_str().to_owned(),
        headers,
    }
}

impl StorageBackend for OpenDalStorage {
    fn put<'a>(&'a self, key: &'a str, bytes: Bytes) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let size = bytes.len() as u64;
            self.operator
                .write(key, bytes)
                .await
                .map_err(map_error("write"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size,
            })
        })
    }

    fn get<'a>(&'a self, key: &'a str) -> StorageFuture<'a, Bytes> {
        Box::pin(async move {
            let buffer = self.operator.read(key).await.map_err(map_error("read"))?;
            Ok(buffer.to_bytes())
        })
    }

    fn head<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let metadata = self.operator.stat(key).await.map_err(map_error("stat"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size: metadata.content_length(),
            })
        })
    }

    fn delete<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ()> {
        Box::pin(async move {
            match self.operator.delete(key).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(_) => Err(StorageError::new("OpenDAL delete failed")),
            }
        })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<ObjectMeta>> {
        Box::pin(async move {
            let mut lister = self
                .operator
                .lister_with(prefix)
                .recursive(true)
                .await
                .map_err(map_error("list"))?;
            let mut objects = Vec::new();
            while let Some(entry) = lister.next().await {
                let entry = entry.map_err(map_error("list entry"))?;
                if entry.metadata().is_file() {
                    objects.push(entry_meta(&entry));
                }
            }
            objects.sort_by(|left, right| left.key.cmp(&right.key));
            Ok(objects)
        })
    }

    fn put_stream<'a>(
        &'a self,
        key: &'a str,
        mut stream: ByteStream,
    ) -> StorageFuture<'a, ObjectMeta> {
        Box::pin(async move {
            let mut writer = self
                .operator
                .writer(key)
                .await
                .map_err(map_error("writer"))?;
            let mut size = 0_u64;
            while let Some(chunk) = stream.next().await {
                let chunk = chunk?;
                size = size.saturating_add(chunk.len() as u64);
                writer
                    .write(chunk)
                    .await
                    .map_err(map_error("stream write"))?;
            }
            writer.close().await.map_err(map_error("stream close"))?;
            Ok(ObjectMeta {
                key: key.to_owned(),
                size,
            })
        })
    }

    fn get_stream<'a>(&'a self, key: &'a str) -> StorageFuture<'a, ByteStream> {
        Box::pin(async move {
            let reader = self
                .operator
                .reader(key)
                .await
                .map_err(map_error("reader"))?;
            let stream = reader
                .into_stream(..)
                .await
                .map_err(map_error("stream open"))?
                .map(|result| {
                    result
                        .map(|buffer| buffer.to_bytes())
                        .map_err(|_| StorageError::new("OpenDAL stream read failed"))
                });
            Ok(Box::pin(stream) as ByteStream)
        })
    }

    fn presign_read<'a>(
        &'a self,
        key: &'a str,
        expires: Duration,
    ) -> StorageFuture<'a, PresignedRequestInfo> {
        Box::pin(async move {
            let request = self
                .operator
                .presign_read(key, expires)
                .await
                .map_err(map_error("presign read"))?;
            Ok(presigned(request))
        })
    }

    fn presign_write<'a>(
        &'a self,
        key: &'a str,
        expires: Duration,
    ) -> StorageFuture<'a, PresignedRequestInfo> {
        Box::pin(async move {
            let request = self
                .operator
                .presign_write(key, expires)
                .await
                .map_err(map_error("presign write"))?;
            Ok(presigned(request))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    #[tokio::test]
    async fn opendal_memory_driver_round_trips_and_streams() {
        let storage = Storage::new(OpenDalStorage::memory().expect("memory operator"));
        storage
            .put("dir/one.txt", "one")
            .await
            .expect("opendal put");
        assert_eq!(storage.get("dir/one.txt").await.expect("get"), "one");
        assert_eq!(storage.list("dir/").await.expect("list").len(), 1);
        storage
            .put_stream(
                "dir/stream.txt",
                futures_util::stream::iter(vec![
                    Ok(Bytes::from_static(b"hello ")),
                    Ok(Bytes::from_static(b"stream")),
                ]),
            )
            .await
            .expect("opendal stream put");
        let mut stream = storage
            .get_stream("dir/stream.txt")
            .await
            .expect("opendal stream get");
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.expect("chunk"));
        }
        assert_eq!(bytes, b"hello stream");
    }

    #[cfg(feature = "opendal-cloud")]
    #[tokio::test]
    async fn s3_driver_presigns_upload_and_download_without_network() {
        let storage = Storage::new(
            OpenDalStorage::s3(
                "bucket",
                "us-east-1",
                "access",
                "secret",
                Some("http://127.0.0.1:9000"),
            )
            .expect("s3 operator"),
        );
        let read = storage
            .presign_read("dir/file.txt", Duration::from_secs(60))
            .await
            .expect("presign read");
        assert_eq!(read.method, "GET");
        assert!(read.url.starts_with("http://127.0.0.1:9000/"));
        let write = storage
            .presign_write("dir/file.txt", Duration::from_secs(60))
            .await
            .expect("presign write");
        assert_eq!(write.method, "PUT");
        assert!(write.url.starts_with("http://127.0.0.1:9000/"));
    }
}
