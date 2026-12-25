#[allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code, unused_imports, clippy::all)]
mod bindings {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
mod app;
pub mod changes;
pub mod island;
pub mod menu;
pub mod message;
pub mod runtime;
pub mod setup;
