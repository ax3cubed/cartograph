# AI-01: can `genai` and `keyring` do what G3 and G4 assume?

**Status.** Source-reading spike, not a live run. No provider key was available and the rule for this
wave is no outbound connection, so every "live" cell below is **not run**. The cells marked *source*
were checked by reading `genai 0.7.6` and `keyring 4.2.0` as downloaded from crates.io into a
scratch project (nothing from them is linked into Cartograph yet). The live checks belong in ignored
integration tests that run on demand with real keys (`cargo test -p cartograph-server -- --ignored`,
written with AI-07's real client).

## genai 0.7.6

| Feature | Anthropic | OpenAI | Gemini | Ollama | OpenAI-compatible |
| --- | --- | --- | --- | --- | --- |
| Streaming text | source: yes | source: yes | source: yes | source: yes | source: yes |
| Streaming tool calls (parallel) | source: `ToolCallChunk` events; parallel ordering **not run** | same | same | same | same |
| Usage in the stream (prompt, completion, cached) | source: `capture_usage`, `Usage.cached_tokens` | source: yes | source: yes | source: partial | not run |
| Reasoning effort | source: `ChatOptions::with_reasoning_effort` | source: yes | source: yes | n/a | not run |
| Anthropic `cache_control` breakpoints | source: `ChatMessage::with_cache_control` | n/a | n/a | n/a | n/a |
| Custom base URL, own `reqwest::Client` | source: `Client::builder().with_reqwest(..)` and a service-target resolver | same | same | same | same |
| Cancel by dropping the stream | not run | not run | not run | not run | not run |
| Ambient env vars read by default | **yes**: `ANTHROPIC_API_KEY`, `OPENAI_API_KEY` (adapter constants) | yes | yes | no key | yes |

Findings and named fallbacks:

1. **Ambient env vars are read by default** (`default_auth` per adapter). AI-07 must replace the
   auth resolver (`with_auth_resolver_fn`) so a key comes only from our key store, as the doc's
   Security note says. Fallback if the resolver can be bypassed by a future genai: the thin native
   call below, which never reads the environment.
2. **Pinning the validated address (AI-09)** needs control of DNS resolution inside the HTTP client.
   genai accepts a ready `reqwest::Client`, which can carry a custom resolver and `redirect(none)`,
   so this should work; **not run**.
3. **genai is young and pulls reqwest 0.13 with rustls and aws-lc** (large build, C code). The wave
   keeps it out of the build: the `ModelClient` trait (AI-07) is the only thing the loop sees.
   Fallback for any provider that fails a live check: a thin native call (reqwest, one request
   body per provider) behind the same trait. Anthropic native is the likeliest first one, since
   `cache_control` and tool streaming are the features the loop leans on.
4. Unverified, therefore not assumed: parallel tool-call streaming order, usage on a stream cut
   short, Ollama `num_ctx` (AI-07 reads it from the server's `/api/show`, not from genai).

## keyring 4.2.0

| Check | Result |
| --- | --- |
| API | `v1` feature keeps `Entry::new(service, user)`, `set_password`, `get_password`, `delete_credential`; native stores are separate crates (`apple-native-keyring-store`, `windows-native-keyring-store`, `zbus-secret-service-keyring-store`). source |
| macOS set / get / delete | not run (would touch the user's real keychain) |
| Windows, Linux with and without Secret Service | not run. source: Linux uses Secret Service over D-Bus, so with none running `Entry` calls fail with a platform error; AI-08 falls back to `~/.cartograph/credentials.toml` (0600) on that error. |
| macOS prompt after the binary is replaced | not run; documented behaviour of Keychain ACLs tied to the code signature. `doctor` explains it (AI-08). |
| Mock store | `keyring-core` ships one; Cartograph's tests use their own in-memory `Vault` instead, so no test can reach a real keychain. |

Fallback: if the keychain misbehaves, the 0600 file is the tested path (AI-08), and the env backend
needs neither.

## Agent Client Protocol crate (phase 0 merge note)

Not read in this wave; AI-23's risk (R8) is still unsized. Left for the stage 6 brief.
