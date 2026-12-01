//! AI-08's routes: `GET /api/v1/ai/providers` (a key is never in it, only `key_saved` and
//! `key_source`), and the write-only `PUT` and `DELETE …/providers/{id}/key`. Writes sit behind
//! the session token like every other write (A3), so a web page can't save or clear a key.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use cartograph_api::types::{
    ApiError, Envelope, ErrorCode, KeySource, KeyWrite, MigrateKeys, Migrated, Provider as Api,
    ProviderKind, Selection,
};
use cartograph_core::paths;

use super::keys::{KeyError, KeyStore, Source};
use super::policy;
use super::registry::{self, Kind, Provider};
use crate::routes::{App, body, error, json};

fn kind(k: Kind) -> ProviderKind {
    match k {
        Kind::Anthropic => ProviderKind::Anthropic,
        Kind::Openai => ProviderKind::Openai,
        Kind::Google => ProviderKind::Gemini,
        Kind::Ollama => ProviderKind::Ollama,
        Kind::OpenaiCompatible => ProviderKind::OpenaiCompatible,
        #[cfg(test)]
        Kind::Fake => ProviderKind::OpenaiCompatible,
    }
}

/// The registry plus the environment's locked provider, if both variables are set.
fn all(app: &App) -> Result<Vec<Provider>, registry::RegistryError> {
    let mut v = registry::load(&app.data_dir)?;
    v.extend(app.keys.env_provider());
    Ok(v)
}

fn origin(p: &Provider) -> String {
    policy::parse(&p.base_url)
        .map(|u| u.origin())
        .unwrap_or_default()
}

fn api(keys: &KeyStore, p: &Provider) -> Api {
    let origin = origin(p);
    let src = keys.resolve(p, &origin).map(|(_, s)| s);
    let local = policy::parse(&p.base_url).is_ok_and(|u| match u.host {
        policy::Host::Ip(ip) => ip.is_loopback(),
        policy::Host::Name(n) => n == "localhost",
    });
    Api {
        id: p.id.clone(),
        name: p.name.clone(),
        kind: kind(p.kind),
        base_url: Some(p.base_url.clone()),
        key_saved: src.is_some(),
        locked: src == Some(Source::Env),
        key_source: match src {
            Some(Source::Env) => KeySource::Env,
            Some(Source::Keychain) => KeySource::Keychain,
            Some(Source::File) => KeySource::File,
            None => KeySource::None,
        },
        models: p.models.clone(),
        local,
    }
}

fn bad_file(e: &registry::RegistryError) -> Response {
    error(&ApiError::new(
        ErrorCode::Unprocessable,
        "providers.toml can't be used",
        &e.to_string(),
        "fix the line it names, or delete the file to use the built-in providers",
    ))
}

fn no_provider() -> Response {
    error(&ApiError::new(
        ErrorCode::NotFound,
        "no such provider",
        "no built-in or providers.toml entry has that id",
        "pick one from GET /api/v1/ai/providers",
    ))
}

fn key_failed(e: &KeyError) -> Response {
    // The messages are fixed strings or platform errors; none can hold a key.
    let code = if *e == KeyError::Locked {
        ErrorCode::Conflict
    } else {
        ErrorCode::Unprocessable
    };
    error(&ApiError::new(
        code,
        "the key wasn't saved",
        &e.to_string(),
        "for a locked key, unset CARTOGRAPH_AI_KEY; otherwise run cartograph doctor",
    ))
}

pub async fn get_providers(State(app): State<Arc<App>>) -> Response {
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        all(&a).map(|ps| ps.iter().map(|p| api(&a.keys, p)).collect::<Vec<_>>())
    })
    .await;
    match done {
        Ok(Ok(rows)) => json(StatusCode::OK, &Envelope::new(0, rows)),
        Ok(Err(e)) => bad_file(&e),
        Err(_) => key_failed(&KeyError::Unavailable("the key store stopped".into())),
    }
}

pub async fn put_key(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    bytes: Bytes,
) -> Response {
    let w: KeyWrite = match body(&bytes) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let ps = all(&a).map_err(|e| bad_file(&e))?;
        let p = ps.iter().find(|p| p.id == id).ok_or_else(no_provider)?;
        a.keys
            .set(p, &origin(p), &w.key)
            .map_err(|e| key_failed(&e))
    })
    .await;
    match done {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(r)) => r,
        Err(_) => key_failed(&KeyError::Unavailable("the key store stopped".into())),
    }
}

pub async fn delete_key(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    bytes: Bytes,
) -> Response {
    if !bytes.is_empty() {
        return error(&ApiError::new(
            ErrorCode::BadRequest,
            "this request takes no body",
            "DELETE …/key deletes the saved key and accepts no fields",
            "send it with an empty body",
        ));
    }
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let ps = all(&a).map_err(|e| bad_file(&e))?;
        let p = ps.iter().find(|p| p.id == id).ok_or_else(no_provider)?;
        a.keys.remove(p).map_err(|e| key_failed(&e))
    })
    .await;
    match done {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(r)) => r,
        Err(_) => key_failed(&KeyError::Unavailable("the key store stopped".into())),
    }
}

const SELECTION: &str = "ai-selection.json";
const TIERS: u8 = 5;
const PICKER_MAX: usize = 6;

fn default_selection() -> Selection {
    Selection {
        provider: "anthropic".into(),
        model: "claude-sonnet-5-5".into(),
        tier: 1,
        ultra: false,
        models: Vec::new(),
    }
}

/// `GET /api/v1/ai/selection`: the saved choice, or the default.
pub async fn get_selection(State(app): State<Arc<App>>) -> Response {
    let saved = std::fs::read(app.data_dir.join(SELECTION))
        .ok()
        .and_then(|b| serde_json::from_slice::<Selection>(&b).ok());
    json(
        StatusCode::OK,
        &Envelope::new(0, saved.unwrap_or_else(default_selection)),
    )
}

/// `PUT /api/v1/ai/selection`: replaces it. It names a provider and models, never a URL or a key.
pub async fn put_selection(State(app): State<Arc<App>>, bytes: Bytes) -> Response {
    let sel: Selection = match body(&bytes) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let short = |s: &String| !s.is_empty() && s.len() <= 200 && !s.chars().any(char::is_control);
    if sel.tier >= TIERS
        || sel.models.len() > PICKER_MAX
        || !short(&sel.provider)
        || !short(&sel.model)
        || !sel.models.iter().all(short)
    {
        return error(&ApiError::new(
            ErrorCode::Unprocessable,
            "this choice can't be saved",
            "tier is 0 to 4, the picker holds at most 6 models, and ids are 1 to 200 characters",
            "reset the setting that changed and try again",
        ));
    }
    let bytes = serde_json::to_vec_pretty(&sel).expect("plain data");
    let wrote = paths::create_private_dir(&app.data_dir)
        .and_then(|()| paths::write_private(&app.data_dir.join(SELECTION), &bytes));
    if let Err(e) = wrote {
        tracing::error!(error = %e, "can't write ai-selection.json");
        return error(&ApiError::new(
            ErrorCode::Internal,
            "can't save the choice",
            "the data folder isn't writable",
            "check the data folder's permissions and free space",
        ));
    }
    json(StatusCode::OK, &Envelope::new(0, sel))
}

/// `POST /api/v1/ai/migrate`: keys from the browser's old `localStorage` go to the key store, and
/// the answer names the providers it saved and the ones it left (unknown id, a locked key, a bad
/// value). A key is never in the answer or an error. The app deletes its copies for the saved ones.
pub async fn migrate(State(app): State<Arc<App>>, bytes: Bytes) -> Response {
    let m: MigrateKeys = match body(&bytes) {
        Ok(m) => m,
        Err(r) => return r,
    };
    if m.keys.len() > 32 {
        return error(&ApiError::new(
            ErrorCode::Unprocessable,
            "too many keys",
            "a migration carries at most 32 keys",
            "send the keys in smaller groups",
        ));
    }
    let a = app.clone();
    let done = tokio::task::spawn_blocking(move || {
        let ps = all(&a).map_err(|e| bad_file(&e))?;
        let mut out = Migrated {
            saved: Vec::new(),
            skipped: Vec::new(),
        };
        for k in &m.keys {
            let ok = ps
                .iter()
                .find(|p| p.id == k.provider)
                .is_some_and(|p| a.keys.set(p, &origin(p), &k.key).is_ok());
            if ok { &mut out.saved } else { &mut out.skipped }.push(k.provider.clone());
        }
        Ok::<_, Response>(out)
    })
    .await;
    match done {
        Ok(Ok(out)) => json(StatusCode::OK, &Envelope::new(0, out)),
        Ok(Err(r)) => r,
        Err(_) => key_failed(&KeyError::Unavailable("the key store stopped".into())),
    }
}
