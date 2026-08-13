//! Desktop binary entry point. Real UI arrives in M3; this is the M0 skeleton.

use dioxus::prelude::*;

fn main() {
    tracing_subscriber::fmt::init();
    dioxus::launch(App);
}

#[component]
fn App() -> Element {
    rsx! {
        div { "corrente — skeleton, no room joined yet" }
    }
}
