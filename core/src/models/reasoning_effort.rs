//! Publishes a reasoning model once per thinking effort, as `<model>:<level>`.
//!
//! VS Code offers no effort control for models of its Ollama provider, but ids are ours to
//! choose. The suffix is removed again on the way upstream, where it becomes `reasoning_effort`.
//! Which levels a model has comes from the provider's model list.

use crate::auth::ModelInfo;
use crate::options::ReasoningEffortOptions;
use crate::pipeline::JsonObject;

/// The ids to publish for a model: one per level, narrowed to the configured levels. A model
/// without a selectable effort is published as itself.
pub fn expand(model: &str, info: Option<&ModelInfo>, options: &ReasoningEffortOptions) -> Vec<String> {
    let wanted = |level: &&String| {
        options.levels.is_empty() || options.levels.iter().any(|wanted| wanted.eq_ignore_ascii_case(level))
    };
    let ids: Vec<_> = levels(info, options).iter().filter(wanted).map(|level| format!("{model}:{level}")).collect();
    if ids.is_empty() { vec![model.into()] } else { ids }
}

/// Splits an id at its last colon. Whether the second part is an effort is for [`match_level`] to
/// decide, once the model is known.
pub fn split(id: &str) -> Option<(&str, &str)> {
    id.rsplit_once(':').filter(|(model, suffix)| !model.is_empty() && !suffix.is_empty())
}

/// The level a suffix names, in the provider's spelling, or `None` if the model does not accept
/// it. An id that merely contains a colon (`llama3.1:8b`) is therefore never cut.
pub fn match_level(info: Option<&ModelInfo>, suffix: &str, options: &ReasoningEffortOptions) -> Option<String> {
    levels(info, options).iter().find(|level| level.eq_ignore_ascii_case(suffix)).cloned()
}

/// Removes the effort when a request moves to a model that would reject it.
pub fn drop_unsupported(request: &mut JsonObject, from: Option<&ModelInfo>, to: Option<&ModelInfo>) {
    let Some(level) = request.get("reasoning_effort").and_then(|v| v.as_str()) else { return };
    let accepted = to.map_or(&[][..], |info| &info.reasoning_efforts);
    // A provider that reports levels for neither model is given the benefit of the doubt.
    let reported = !accepted.is_empty() || from.is_some_and(|info| !info.reasoning_efforts.is_empty());
    if reported && !accepted.iter().any(|a| a.eq_ignore_ascii_case(level)) {
        request.remove("reasoning_effort");
    }
}

fn levels<'a>(info: Option<&'a ModelInfo>, options: &ReasoningEffortOptions) -> &'a [String] {
    info.filter(|_| options.enabled).map_or(&[], |info| &info.reasoning_efforts)
}
