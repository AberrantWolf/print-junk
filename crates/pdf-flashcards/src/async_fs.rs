//! Target-aware asynchronous filesystem facade.

use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
pub async fn read(path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    tokio::fs::read(path).await
}

#[cfg(target_arch = "wasm32")]
pub async fn read(_path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "path-based filesystem reads are not supported on wasm32",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    tokio::fs::read_to_string(path).await
}

#[cfg(target_arch = "wasm32")]
pub async fn read_to_string(_path: impl AsRef<Path>) -> std::io::Result<String> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "path-based filesystem reads are not supported on wasm32",
    ))
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    tokio::fs::write(path, contents).await
}

#[cfg(target_arch = "wasm32")]
pub async fn write(_path: impl AsRef<Path>, _contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "path-based filesystem writes are not supported on wasm32",
    ))
}
