use std::collections::BTreeMap;

use minijinja::{Environment, UndefinedBehavior};
use serde_json::Value;

use crate::error::{RecineError, Result};

/// Render a template string with the given vars.
pub fn render(template: &str, vars: &BTreeMap<String, Value>) -> Result<String> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.add_template("t", template)
        .map_err(|e| RecineError::Template(format!("parse: {e}")))?;
    let tmpl = env
        .get_template("t")
        .map_err(|e| RecineError::Template(format!("get: {e}")))?;
    tmpl.render(vars)
        .map_err(|e| RecineError::Template(format!("render: {e}")))
}

/// Build the standard set of template variables.
pub fn standard_vars(
    task: &str,
    n_calls: u64,
    cost: f64,
    elapsed_seconds: u64,
    extra_env: &BTreeMap<String, String>,
) -> BTreeMap<String, Value> {
    let mut vars: BTreeMap<String, Value> = BTreeMap::new();

    vars.insert("task".into(), Value::String(task.to_string()));
    vars.insert("n_model_calls".into(), Value::from(n_calls));
    vars.insert("model_cost".into(), Value::from(cost));
    vars.insert("elapsed_seconds".into(), Value::from(elapsed_seconds));

    // System info, mirroring mini's platform.uname() shape (system/release/version/machine).
    vars.insert("system".into(), Value::String(system_name().into()));
    vars.insert("release".into(), Value::String(std::env::consts::FAMILY.into()));
    vars.insert("version".into(), Value::String(std::env::consts::OS.into()));
    vars.insert("machine".into(), Value::String(std::env::consts::ARCH.into()));

    for (k, v) in extra_env {
        vars.entry(k.clone()).or_insert_with(|| Value::String(v.clone()));
    }
    vars
}

/// Human-friendly OS family name aligned with mini's expectations.
/// On Windows we return "Windows", on macOS "Darwin", on Linux "Linux".
fn system_name() -> &'static str {
    match std::env::consts::OS {
        "macos" => "Darwin",
        "windows" => "Windows",
        "linux" => "Linux",
        other => other,
    }
}
