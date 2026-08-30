//! Target-aware asynchronous filesystem facade.

use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
pub async fn read(path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    tokio::fs::read(path).await
}

#[cfg(target_arch = "wasm32")]
pub async fn read(path: impl AsRef<Path>) -> std::io::Result<Vec<u8>> {
    std::future::ready(std::fs::read(path)).await
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    tokio::fs::read_to_string(path).await
}

#[cfg(target_arch = "wasm32")]
pub async fn read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    std::future::ready(std::fs::read_to_string(path)).await
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    tokio::fs::write(path, contents).await
}

#[cfg(target_arch = "wasm32")]
pub async fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    std::future::ready(std::fs::write(path, contents)).await
}
