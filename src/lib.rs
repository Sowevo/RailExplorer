pub mod data;
mod geo;
pub mod index;
pub mod journey;
mod memory;
mod names;
mod network;
mod pbf;
pub mod preview;
pub mod routing;
pub mod store;
use serde_json::{Value, json};

#[derive(Debug)]
struct QueryError(Value);
impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0["error"])
    }
}
impl std::error::Error for QueryError {}
fn problem(code: &str, msg: &str, mut fields: Value) -> anyhow::Error {
    fields["ok"] = false.into();
    fields["code"] = code.into();
    fields["error"] = msg.into();
    QueryError(fields).into()
}
pub fn failure(err: anyhow::Error) -> Value {
    match err.downcast::<QueryError>() {
        Ok(e) => e.0,
        Err(e) => json!({"ok":false,"code":"error","error":format!("{e:#}")}),
    }
}
