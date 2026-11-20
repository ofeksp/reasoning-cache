//! `arc`: CPU-ARC demo CLI. Currently just prints the resolved role/model table.

use arc_llm::Role;

fn main() {
    println!("CPU-ARC demo: model roles");
    for role in Role::ALL {
        let model = role.resolve_model(|k| std::env::var(k).ok());
        println!("  {role} ({role:?}): {model}");
    }
}
