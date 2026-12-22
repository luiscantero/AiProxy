use std::sync::Arc;

use async_trait::async_trait;

use crate::error::ProxyError;
use crate::models::replacement::ReplacementService;
use crate::models::{reasoning_effort, retired};
use crate::options::SharedOptions;
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

/// When the upstream rejects a model because it was retired, sends the request to the newest
/// model of the same line and makes the swap permanent.
///
/// It runs inside [`super::ModelFallback`]. Without a successor the error continues outwards, and
/// fallback picks one of the other selected models for this request.
pub struct ModelRetirement {
    options: SharedOptions,
    replacements: Arc<ReplacementService>,
}

impl ModelRetirement {
    pub fn new(options: SharedOptions, replacements: Arc<ReplacementService>) -> Self {
        Self { options, replacements }
    }
}

#[async_trait]
impl ChatMiddleware for ModelRetirement {
    fn name(&self) -> &'static str {
        "ModelReplacement"
    }

    fn description(&self) -> String {
        "Replaces a model the provider has retired with the newest version of the same model line, and keeps accepting \
         the old name. If the line has ended, the request goes to another selected model."
            .into()
    }

    fn is_enabled(&self) -> bool {
        self.options.read().model_replacement.enabled
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let error = match next.run(context).await {
            Err(ProxyError::Upstream { status, body }) if self.is_enabled() && retired::is_retired(status, &body) => {
                ProxyError::Upstream { status, body }
            }
            result => return result,
        };
        let provider = context.provider.clone();
        let Some(successor) = self.replacements.replace_retired(&provider, &context.model).await? else {
            return Err(error);
        };
        let infos = provider.model_infos();
        reasoning_effort::drop_unsupported(&mut context.request, infos.get(&context.model), infos.get(&successor));
        context.redirect(provider, &successor);
        next.run(context).await
    }
}
