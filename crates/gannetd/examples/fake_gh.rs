use serde_json::json;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ends = std::env::var("GANNET_FAKE_CI").unwrap_or_else(|_| "success".to_owned());
    let asked: Vec<&str> = args.iter().map(String::as_str).collect();
    let told = match asked.as_slice() {
        ["run", "list", "--commit", _, ..] => json!([{
            "databaseId": 77,
            "workflowName": "CI",
            "status": "completed",
            "conclusion": ends,
            "url": "https://github.com/ada/storefront/actions/runs/77",
        }]),
        ["run", "view", "77", "--json", "jobs"] => json!({ "jobs": [
            { "name": "daemon (windows-latest)", "conclusion": ends },
            { "name": "app", "conclusion": "success" },
        ]}),
        _ => std::process::exit(1),
    };
    println!("{told}");
}
