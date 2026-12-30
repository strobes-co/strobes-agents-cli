//! Tools the program around this library offers agents itself, beside the ones
//! from MCP servers. The desktop app has one that starts its Android.

use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

type Answer = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;
type Run = Arc<dyn Fn(Value) -> Answer + Send + Sync>;

struct Tool {
    name: &'static str,
    description: &'static str,
    schema: Value,
    run: Run,
}

static TOOLS: RwLock<Vec<Tool>> = RwLock::new(Vec::new());

/// Offers a tool from the next message on. One with the same name is replaced.
pub fn offer<F, A>(name: &'static str, description: &'static str, schema: Value, run: F)
where
    F: Fn(Value) -> A + Send + Sync + 'static,
    A: Future<Output = Result<String, String>> + Send + 'static,
{
    let tool = Tool { name, description, schema, run: Arc::new(move |v| Box::pin(run(v))) };
    let mut tools = TOOLS.write().unwrap_or_else(|e| e.into_inner());
    tools.retain(|t| t.name != name);
    tools.push(tool);
}

pub fn withdraw(name: &str) {
    TOOLS.write().unwrap_or_else(|e| e.into_inner()).retain(|t| t.name != name);
}

/// As the server expects them in `client_tools`.
pub fn list() -> Vec<Value> {
    let tools = TOOLS.read().unwrap_or_else(|e| e.into_inner());
    tools.iter().map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.schema})).collect()
}

/// None when there is no such tool.
pub async fn call(name: &str, input: &Value) -> Option<Result<String, String>> {
    let run = TOOLS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|t| t.name == name)?.run.clone();
    Some(run(input.clone()).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn offered_called_and_withdrawn() {
        offer("t_echo", "Says it back", json!({"type": "object"}), |v| async move { Ok(v["text"].to_string()) });
        assert!(list().iter().any(|t| t["name"] == "t_echo"));
        assert_eq!(call("t_echo", &json!({"text": 1})).await, Some(Ok("1".into())));
        withdraw("t_echo");
        assert_eq!(call("t_echo", &json!({})).await, None);
    }
}
