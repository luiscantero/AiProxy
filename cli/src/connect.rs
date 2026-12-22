//! The interactive commands: signing in and choosing models.

use std::io::{BufRead, IsTerminal, Write};

use aiproxy_core::auth::{self, OpenAiCompatibleProvider, ProviderRef, SignIn};
use aiproxy_core::models::replacement::{prune, refresh_infos};
use aiproxy_core::server::App;

use crate::Failure;

pub async fn connect(app: &App, provider: &ProviderRef) -> Result<(), Failure> {
    match provider.sign_in() {
        SignIn::DeviceCode => sign_in_to_copilot(app).await?,
        SignIn::ApiKey => {
            let compatible = app.compatible.iter().find(|p| auth::AuthProvider::name(&***p) == provider.name());
            enter_api_key(compatible.ok_or_else(|| Failure("The provider is gone.".into(), 1))?).await?;
        }
    }
    select_models(app, provider).await
}

async fn sign_in_to_copilot(app: &App) -> Result<(), Failure> {
    println!("\n== AiProxy: Connect to GitHub Copilot ==\n");
    let code = app.copilot.begin_sign_in().await?;
    println!("  1. Open this URL in your browser:  {}", code.verification_uri);
    println!("  2. Enter the code:                  {}\n", code.user_code);
    println!("     (Browser will be opened automatically. Waiting for you to authorize...)\n");
    auth::open_browser(&code.verification_uri);
    app.copilot.finish_sign_in(&code).await?;
    println!("  GitHub authorization granted.");
    Ok(())
}

async fn enter_api_key(provider: &OpenAiCompatibleProvider) -> Result<(), Failure> {
    use aiproxy_core::auth::AuthProvider;
    println!("\n== AiProxy: Connect to {} ({}) ==\n", provider.name(), provider.base_url());
    let existing = provider.access_token().await.ok();
    let prompt = match existing {
        Some(_) => "  Enter API key [press Enter to keep the existing key]: ",
        None => "  Enter API key: ",
    };
    let key = loop {
        let entered = read_secret(prompt)?;
        match (entered.trim(), &existing) {
            ("", Some(key)) => break key.clone(),
            ("", None) => println!("  An API key is required. Try again."),
            (key, _) => break key.to_string(),
        }
    };
    println!("\n  Checking the key...");
    provider.connect(&key).await?;
    Ok(())
}

pub async fn select_models(app: &App, provider: &ProviderRef) -> Result<(), Failure> {
    let name = provider.name();
    println!("\n== AiProxy: Select {name} models ==\n");
    let catalog = provider.fetch_catalog().await?;
    let catalog =
        catalog.ok_or_else(|| Failure(format!("'{name}' is not connected. Run 'AiProxy connect {name}' first."), 1))?;
    if catalog.models.is_empty() {
        return Err(Failure("The provider returned no usable models.".into(), 1));
    }

    println!("Available models:");
    let ids: Vec<&String> = catalog.models.keys().collect();
    for (i, (id, info)) in catalog.models.iter().enumerate() {
        let title = info.name.as_ref().map(|name| format!("  ({name})")).unwrap_or_default();
        let context = info.max_context_window_tokens.map(|tokens| format!("  ctx={tokens}")).unwrap_or_default();
        let efforts = info.reasoning_efforts.join("|");
        let efforts = if efforts.is_empty() { efforts } else { format!("  effort={efforts}") };
        println!("  [{:>3}] {id}{title}{context}{efforts}", i + 1);
    }
    println!();
    if !catalog.excluded.is_empty() {
        println!("Not listed ({}):", catalog.excluded.len());
        for (id, reason) in &catalog.excluded {
            println!("        {id}  -  {reason}");
        }
        println!();
    }

    let current = provider.selected_models();
    let numbers = current.iter().filter_map(|model| ids.iter().position(|id| *id == model));
    let default = numbers.map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(",");
    let selected = loop {
        let hint = if default.is_empty() { " for all): ".into() } else { format!(") [default: {default}]: ") };
        let line = read_line(&format!("Select model(s) (e.g. 1,3 or *{hint}"))?;
        let input = if line.trim().is_empty() { &default } else { &line };
        match parse_selection(input, &ids) {
            Ok(selected) => break selected,
            Err(message) => println!("  {message} Try again."),
        }
    };

    provider.update_models(&mut |mut state| {
        state.selected_models = selected.clone();
        state.replacements = prune(&state.replacements, &selected);
        refresh_infos(&mut state, &catalog);
        Ok(state)
    })?;
    println!("\nSaved to           : {}", app.store.path(name).display());
    println!("Selected models    : {}\n", selected.join(", "));
    Ok(())
}

/// Reads "1,3" or "*" against the listed models.
fn parse_selection(input: &str, ids: &[&String]) -> Result<Vec<String>, String> {
    if input.trim() == "*" {
        return Ok(ids.iter().map(|id| id.to_string()).collect());
    }
    let mut selected: Vec<String> = Vec::new();
    for part in input.split([',', ' ']).map(str::trim).filter(|part| !part.is_empty()) {
        let number: usize = part.parse().map_err(|_| format!("'{part}' is not a number."))?;
        let id = number.checked_sub(1).and_then(|i| ids.get(i));
        let id = id.ok_or_else(|| format!("{number} is out of range (1..{}).", ids.len()))?;
        if !selected.contains(id) {
            selected.push(id.to_string());
        }
    }
    if selected.is_empty() { Err("No models selected.".into()) } else { Ok(selected) }
}

fn read_line(prompt: &str) -> Result<String, Failure> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(Failure("Cancelled.".into(), 130));
    }
    Ok(line)
}

/// Reads a line without showing it, unless the input does not come from a keyboard.
fn read_secret(prompt: &str) -> Result<String, Failure> {
    if std::io::stdin().is_terminal() { Ok(rpassword::prompt_password(prompt)?) } else { read_line(prompt) }
}

#[cfg(test)]
mod tests {
    use super::parse_selection;

    #[test]
    fn reads_numbers_and_the_star() {
        let ids = ["a", "b", "c"].map(String::from);
        let ids: Vec<&String> = ids.iter().collect();
        assert_eq!(parse_selection("*", &ids).unwrap(), ["a", "b", "c"]);
        assert_eq!(parse_selection("1,3 1", &ids).unwrap(), ["a", "c"]);
        for invalid in ["4", "0", "x", "", ","] {
            assert!(parse_selection(invalid, &ids).is_err(), "{invalid}");
        }
    }
}
