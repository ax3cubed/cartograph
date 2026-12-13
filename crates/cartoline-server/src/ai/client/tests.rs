use futures_util::StreamExt;
use serde_json::json;

use super::fake::Fake;
use super::*;

fn req(content: &str) -> ModelRequest {
    ModelRequest {
        model: "fake-1".into(),
        system: "s".into(),
        messages: vec![Message {
            role: Role::User,
            content: content.into(),
        }],
        tools: vec![],
        effort: None,
        max_output_tokens: 100,
        steps: vec![],
    }
}

fn run<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn the_fake_drives_a_tool_round_then_an_answer_with_no_network() {
    let fake = Fake::new(vec![
        vec![
            ModelEvent::ToolCall {
                id: "c1".into(),
                name: "search".into(),
                args: json!({"q": "x"}),
                signature: None,
            },
            ModelEvent::Done,
        ],
        vec![
            ModelEvent::Text("done".into()),
            ModelEvent::Usage {
                prompt: 5,
                completion: 1,
                cached: 0,
                cache_write: 0,
            },
            ModelEvent::Done,
        ],
    ]);
    let (first, second) = run(async {
        let a: Vec<_> = fake.stream(req("q")).collect().await;
        let b: Vec<_> = fake.stream(req("q2")).collect().await;
        (a, b)
    });
    assert!(matches!(first[0], Ok(ModelEvent::ToolCall { ref name, .. }) if name == "search"));
    assert_eq!(second[0], Ok(ModelEvent::Text("done".into())));
    assert_eq!(fake.seen.lock().unwrap().len(), 2);
}

#[test]
fn a_failing_round_is_an_error_item_and_an_empty_script_ends_the_stream() {
    let fake = Fake::failing("boom");
    let (a, b) = run(async {
        let a: Vec<_> = fake.stream(req("q")).collect().await;
        let b: Vec<_> = fake.stream(req("q")).collect().await;
        (a, b)
    });
    assert_eq!(a, vec![Err(ModelError("boom".into()))]);
    assert!(b.is_empty());
}
