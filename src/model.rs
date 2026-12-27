use crate::config::default_models_dir;
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::AsyncWriteExt;

struct ModelSpec {
    name: &'static str,
    onnx_url: &'static str,
    tokenizer_url: &'static str,
}

const MODELS: &[ModelSpec] = &[
    ModelSpec {
        name: "bge-small-en-v1.5",
        onnx_url:
            "https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/main/onnx/model_quantized.onnx",
        tokenizer_url:
            "https://huggingface.co/Xenova/bge-small-en-v1.5/resolve/main/tokenizer.json",
    },
    ModelSpec {
        name: "all-MiniLM-L6-v2",
        onnx_url:
            "https://huggingface.co/Xenova/all-MiniLM-L6-v2/resolve/main/onnx/model_quantized.onnx",
        tokenizer_url: "https://huggingface.co/Xenova/all-MiniLM-L6-v2/resolve/main/tokenizer.json",
    },
];

pub async fn pull_model(name: &str) -> Result<()> {
    let spec = MODELS
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(name))
        .with_context(|| {
            let names: Vec<&str> = MODELS.iter().map(|m| m.name).collect();
            format!("Unknown model '{name}'. Supported: {}", names.join(", "))
        })?;

    let dir = default_models_dir().join(spec.name);
    std::fs::create_dir_all(&dir)?;

    let client = crate::proxy::apply_proxy(reqwest::Client::builder())
        .map_err(|e| anyhow::anyhow!(e))?
        .build()
        .context("Failed to build HTTP client")?;
    let model_dest = dir.join("model.onnx");
    let tok_dest = dir.join("tokenizer.json");

    println!(
        "Downloading {} ONNX weights -> {}",
        spec.name,
        model_dest.display()
    );
    let model_sha = download_and_hash(&client, spec.onnx_url, &model_dest).await?;
    println!("  model.onnx sha256: {model_sha}");

    println!("Downloading tokenizer.json -> {}", tok_dest.display());
    let tok_sha = download_and_hash(&client, spec.tokenizer_url, &tok_dest).await?;
    println!("  tokenizer.json sha256: {tok_sha}");

    println!(
        "\nModel ready! Rebuild with `cargo build --release --features semantic` to enable native ONNX inference."
    );
    Ok(())
}

async fn download_and_hash(client: &reqwest::Client, url: &str, dest: &Path) -> Result<String> {
    let resp = client.get(url).send().await?;
    if !resp.status().is_success() {
        bail!("Download failed ({}) for {url}", resp.status());
    }
    let tmp = dest.with_extension(format!("part.{}", std::process::id()));
    let result = async {
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut stream = resp.bytes_stream();
        let mut hasher = Sha256::new();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk?;
            hasher.update(&bytes);
            file.write_all(&bytes).await?;
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, dest).await?;
        Ok::<String, anyhow::Error>(hex::encode(hasher.finalize()))
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}
