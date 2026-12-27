//! API keys for the web backend.

use rand::RngExt;
use sha2::{Digest, Sha256};
use sqlx::types::Json;

use super::models::{ApiKey, CreatedApiKey};
use super::pool::{DbResult, pool};

/// How many leading characters of a key are stored in the clear, to list it by and to look it up by.
const PREFIX_LENGTH: usize = 16;

/// Every key's metadata (never the hash), newest first.
pub async fn list() -> DbResult<Vec<ApiKey>> {
    let keys = sqlx::query_as(
        "SELECT id, label, key_prefix, COALESCE(scopes, '[]'::jsonb) AS scopes, created_at, last_used_at
         FROM api_keys ORDER BY created_at DESC",
    )
    .fetch_all(&pool().await?)
    .await?;
    Ok(keys)
}

/// Create a key; only its SHA-256 hash is stored, so the returned secret cannot be recovered later.
pub async fn create(label: &str, scopes: Vec<String>) -> DbResult<CreatedApiKey> {
    let key = format!("knik_live_{}", hex(&rand::rng().random::<[u8; 24]>()));
    let created = CreatedApiKey {
        id: uuid::Uuid::new_v4().to_string(),
        label: label.to_string(),
        key_prefix: key[..PREFIX_LENGTH].to_string(),
        scopes,
        key,
    };
    sqlx::query("INSERT INTO api_keys (id, label, key_prefix, key_hash, scopes) VALUES ($1, $2, $3, $4, $5)")
        .bind(&created.id)
        .bind(&created.label)
        .bind(&created.key_prefix)
        .bind(hash(&created.key))
        .bind(Json(&created.scopes))
        .execute(&pool().await?)
        .await?;
    Ok(created)
}

/// The id of the stored key with this secret. Hashes are compared in constant time.
pub async fn find_id(key: &str) -> DbResult<Option<String>> {
    let prefix: String = key.chars().take(PREFIX_LENGTH).collect();
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT id, key_hash FROM api_keys WHERE key_prefix = $1")
        .bind(prefix)
        .fetch_all(&pool().await?)
        .await?;
    let wanted = hash(key);
    Ok(rows.into_iter().find(|(_, stored)| same(stored, &wanted)).map(|(id, _)| id))
}

pub async fn mark_used(key_id: &str) -> DbResult<()> {
    sqlx::query("UPDATE api_keys SET last_used_at = CURRENT_TIMESTAMP WHERE id = $1")
        .bind(key_id)
        .execute(&pool().await?)
        .await?;
    Ok(())
}

pub async fn delete(key_id: &str) -> DbResult<bool> {
    let done = sqlx::query("DELETE FROM api_keys WHERE id = $1").bind(key_id).execute(&pool().await?).await?;
    Ok(done.rows_affected() > 0)
}

fn hash(key: &str) -> String {
    hex(&Sha256::digest(key.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_match_only_the_same_key() {
        assert_eq!(hash("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert!(same(&hash("abc"), &hash("abc")));
        assert!(!same(&hash("abc"), &hash("abd")));
        assert!(!same("", &hash("abc")));
    }
}
