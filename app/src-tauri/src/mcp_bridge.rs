//! Registro explícito de operações usadas pelo MCP no processo do aplicativo.

mod confirmations;
mod database;
mod env;
mod handoff;
mod laravel;
mod projects;
mod runtime;
mod services;
mod settings;
mod tasks;
mod workers;

pub(crate) use confirmations::ConfirmationState;
pub(crate) use tasks::TaskState;

use std::{collections::BTreeMap, future::Future, pin::Pin, sync::Arc};

use larafim_mcp::{Feature, NoArgs, ToolError, ToolResult, ToolSpec, schemars::JsonSchema};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use tauri::{AppHandle, Manager};

type Call = Pin<Box<dyn Future<Output = ToolResult> + Send>>;
type Handler = Box<dyn Fn(AppHandle, Map<String, Value>) -> Call + Send + Sync>;

struct Tool {
    specification: ToolSpec,
    invoke: Handler,
}

fn localize(feature: &mut Feature) {
    feature.title = larafim_core::i18n::tr(&feature.title);
    feature.description = larafim_core::i18n::tr(&feature.description);
}

#[derive(Default)]
struct Tools(BTreeMap<&'static str, Tool>);

impl Tools {
    fn add<A, F, Fut>(&mut self, name: &'static str, title: &str, description: &str, read_only: bool, run: F)
    where
        A: DeserializeOwned + JsonSchema + Send + 'static,
        F: Fn(AppHandle, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ToolResult> + Send + 'static,
    {
        let specification = ToolSpec::new::<A>(name, title, description, read_only);
        let run = Arc::new(run);
        let invoke = Box::new(move |app, args| {
            let run = Arc::clone(&run);
            Box::pin(async move {
                let args = serde_json::from_value(Value::Object(args))
                    .map_err(|error| ToolError::new("invalid_input", error.to_string()))?;
                run(app, args).await
            }) as Call
        });
        assert!(self.0.insert(name, Tool { specification, invoke }).is_none(), "ferramenta MCP duplicada: {name}");
    }

    fn specifications(&self) -> impl Iterator<Item = &ToolSpec> {
        self.0.values().map(|tool| &tool.specification)
    }
}

fn output(value: impl Serialize) -> ToolResult {
    serde_json::to_value(value).map_err(|error| ToolError::new("error", error.to_string()))
}

pub(crate) struct Bridge(Arc<Tools>);

impl Bridge {
    pub(crate) fn new() -> Self {
        let mut tools = Tools::default();
        projects::register(&mut tools);
        database::register(&mut tools);
        env::register(&mut tools);
        handoff::register(&mut tools);
        laravel::register(&mut tools);
        runtime::register(&mut tools);
        services::register(&mut tools);
        settings::register(&mut tools);
        tasks::register(&mut tools);
        workers::register(&mut tools);
        Self(Arc::new(tools))
    }

    pub(crate) fn features(&self) -> Vec<Feature> {
        self.0.specifications().map(|spec| {
            let mut feature = spec.feature.clone();
            localize(&mut feature);
            feature
        }).collect()
    }
}

pub(crate) fn start(app: &AppHandle) {
    let state = app.state::<crate::AppState>();
    let root = state.paths.root().to_owned();
    let tools = Arc::clone(&app.state::<Bridge>().0);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let result = larafim_mcp::pipe::serve(&root, move |request| {
            let tools = Arc::clone(&tools);
            let app = app.clone();
            async move {
                match request {
                    larafim_mcp::pipe::Request::List => output(tools.specifications().map(|spec| {
                        let mut spec = spec.clone();
                        localize(&mut spec.feature);
                        spec
                    }).collect::<Vec<_>>()),
                    larafim_mcp::pipe::Request::Call { name, args } => match tools.0.get(name.as_str()) {
                        Some(tool) => (tool.invoke)(app, args).await,
                        None => Err(ToolError::new("unknown_tool", "Ferramenta MCP desconhecida.")),
                    },
                }
            }
        }).await;
        if let Err(error) = result {
            tracing::warn!("canal do MCP indisponível: {error}");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // Monta o catálogo inteiro como o app faz ao abrir: um schema inválido
    // entra em pânico aqui, e não na mão da pessoa.
    #[test]
    fn catalogo_completo_tem_schemas_validos() {
        let bridge = Bridge::new();
        let specs: Vec<_> = bridge.0.specifications().collect();
        assert!(specs.len() > 50, "catálogo incompleto: {}", specs.len());
        for spec in specs {
            let value = serde_json::to_value(spec).unwrap();
            assert_eq!(value["input_schema"]["type"], "object", "{}", spec.feature.name);
        }
    }
}
