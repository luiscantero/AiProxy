//! The proxy as a whole: [`App`] wires it up, [`start`] serves it.

mod control;
pub mod ollama;
mod openai;

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use futures_util::Stream;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::auth::{CopilotProvider, EncryptedStore, OpenAiCompatibleProvider, ProviderRef, TokenStore};
use crate::error::ProxyError;
use crate::models::priority;
use crate::models::replacement::ReplacementService;
use crate::models::resolver::{ProviderModels, list_all};
use crate::options::{AiProxyOptions, SharedOptions, data_directory};
use crate::pipeline::middlewares::{
    CacheAligner, Caveman, Gearbox, GearboxState, JsonCrusher, LlmTransformer, LogCompressor, Logging, ModelFallback,
    ModelRetirement, PixelPress,
};
use crate::pipeline::upstream::UpstreamInvoker;
use crate::pipeline::{ChatMiddleware, ChatPipeline};

type BodyStream = Pin<Box<dyn Stream<Item = Result<Bytes, ProxyError>> + Send>>;

/// Answered on `/`, which is also how another AiProxy recognizes this one.
const GREETING: &str = "AiProxy is running.\n";

/// Everything the proxy consists of. Both front ends create one.
pub struct App {
    pub options: SharedOptions,
    pub copilot: Arc<CopilotProvider>,
    pub compatible: Vec<Arc<OpenAiCompatibleProvider>>,
    pub store: Arc<dyn TokenStore>,
    pub replacements: Arc<ReplacementService>,
    pub gearbox: Arc<Gearbox>,
    pub gearbox_state: Arc<GearboxState>,
    pub pipeline: ChatPipeline,
}

/// What [`App::prepare`] found.
pub struct StartupReport {
    pub connected: Vec<ProviderModels>,
    pub warnings: Vec<String>,
}

impl App {
    pub fn new(options: AiProxyOptions) -> Result<Arc<Self>, ProxyError> {
        Ok(Self::with_store(options, Arc::new(EncryptedStore::new(data_directory())?)))
    }

    pub fn with_store(options: AiProxyOptions, store: Arc<dyn TokenStore>) -> Arc<Self> {
        // No limit on the whole request: long answers are normal. The read timeout is the longest
        // silence, which a model may need to think.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(600))
            .build()
            .unwrap_or_default();
        let options = SharedOptions::new(options);

        let copilot = Arc::new(CopilotProvider::new(options.clone(), store.clone(), http.clone()));
        let configured = options.read().open_ai_providers.clone();
        let compatible: Vec<_> = configured
            .into_iter()
            .filter(|p| !p.name.trim().is_empty() && !p.base_url.trim().is_empty())
            .map(|p| Arc::new(OpenAiCompatibleProvider::new(p, store.clone(), http.clone())))
            .collect();
        let mut providers: Vec<ProviderRef> = vec![copilot.clone()];
        providers.extend(compatible.iter().map(|p| p.clone() as ProviderRef));

        let gearbox_state = Arc::new(GearboxState::new(&options.read().gearbox.selected));
        let gearbox = Arc::new(Gearbox::new(options.clone(), gearbox_state.clone(), providers.clone()));
        let replacements = Arc::new(ReplacementService::new(options.clone(), providers.clone()));
        let transformer = LlmTransformer::new(options.clone(), providers.clone(), http.clone());

        // Outermost first. Logging sees the request as the client sent it. The text is changed
        // before the retries, which then only re-send it, and a retired model is first replaced
        // by a newer version of itself before fallback turns to a different one.
        let middlewares: Vec<Arc<dyn ChatMiddleware>> = vec![
            Arc::new(Logging),
            Arc::new(CacheAligner),
            Arc::new(JsonCrusher),
            Arc::new(LogCompressor),
            gearbox.clone(),
            Arc::new(Caveman::new(options.clone(), Arc::new(transformer))),
            Arc::new(PixelPress::new(options.clone())),
            Arc::new(ModelFallback::new(options.clone(), providers.clone())),
            Arc::new(ModelRetirement::new(options.clone(), replacements.clone())),
        ];
        let terminal = Box::new(UpstreamInvoker::new(options.clone(), http));
        let pipeline = ChatPipeline { middlewares, terminal };

        Arc::new(Self { options, copilot, compatible, store, replacements, gearbox, gearbox_state, pipeline })
    }

    pub fn providers(&self) -> Vec<ProviderRef> {
        let compatible = self.compatible.iter().map(|p| p.clone() as ProviderRef);
        std::iter::once(self.copilot.clone() as ProviderRef).chain(compatible).collect()
    }

    /// Checks the configuration against the connected models. Call it once, before [`start`].
    pub fn prepare(&self) -> StartupReport {
        self.replacements.apply_saved();
        let connected = list_all(&self.providers());

        let mut warnings = Vec::new();
        let models: Vec<String> = connected.iter().flat_map(|p| p.models.clone()).collect();
        let unmatched = priority::unmatched(&self.options.read().model_priority_high_to_low, &models);
        if !unmatched.is_empty() {
            let entries = unmatched.join(", ");
            warnings.push(format!("ModelPriorityHighToLow: {entries} (matches no connected model; ignored)"));
        }
        warnings.extend(self.pipeline.middlewares.iter().flat_map(|m| m.validate_models(&connected)));

        let gearbox = self.gearbox.clone();
        self.replacements.on_change(move |connected| gearbox.rebuild_auto_gears(connected));
        StartupReport { connected, warnings }
    }

    /// Reads the model lists now and then every few hours, so most retired models are replaced
    /// before a request fails. Runs in the background until the returned task is aborted.
    pub fn keep_models_current(&self) -> JoinHandle<()> {
        let (service, options) = (self.replacements.clone(), self.options.read().model_replacement.clone());
        tokio::spawn(async move {
            if !options.enabled {
                return;
            }
            loop {
                service.refresh_all().await;
                if options.refresh_hours <= 0.0 {
                    return;
                }
                // A year at most: the timer cannot represent every number.
                tokio::time::sleep(Duration::from_secs_f64(options.refresh_hours.min(8760.0) * 3600.0)).await;
            }
        })
    }
}

fn router(app: Arc<App>) -> Router {
    let apis = app.options.read().apis.clone();
    let mut router = Router::new()
        .route("/", get(|| async { GREETING }))
        .route("/models/state", get(control::models_state))
        .route("/models/refresh", post(control::refresh_models))
        .route("/models/select", post(control::select_model))
        .route("/models/replace", post(control::replace_model))
        .route("/models/accept", post(control::accept_replacement))
        .route("/models/forget", post(control::forget_model))
        .route("/gearbox", get(control::gearbox_page))
        .route("/gearbox/state", get(control::gearbox_state))
        .route("/gearbox/shift", post(control::shift));
    if apis.open_ai {
        router = router.route("/v1/models", get(openai::models)).route("/v1/chat/completions", post(openai::chat));
    }
    if apis.ollama {
        router = router
            .route("/api/version", get(ollama::version))
            .route("/api/tags", get(ollama::tags))
            .route("/api/show", post(ollama::show))
            .route("/api/chat", post(ollama::chat));
    }
    // Prompts with images easily exceed axum's default limit of 2 MB.
    router.layer(DefaultBodyLimit::disable()).with_state(app)
}

/// A running proxy. It stops accepting connections when dropped.
pub struct Server {
    addresses: Vec<SocketAddr>,
    listeners: Vec<JoinHandle<()>>,
    stop: watch::Sender<()>,
}

#[derive(Debug)]
pub enum StartError {
    InvalidUrl(String),
    /// Something is already listening at this address.
    AddressInUse(SocketAddr),
    Io(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidUrl(message) | Self::Io(message) => f.write_str(message),
            Self::AddressInUse(address) => write!(f, "{address} is already in use."),
        }
    }
}

impl std::error::Error for StartError {}

/// Listens at the configured address.
pub async fn start(app: Arc<App>) -> Result<Server, StartError> {
    let url = app.options.read().listen_url.clone();
    let mut listeners = Vec::new();
    for address in listen_addresses(&url).map_err(StartError::InvalidUrl)? {
        match TcpListener::bind(address).await {
            Ok(listener) => listeners.push(listener),
            Err(e) if e.kind() == ErrorKind::AddrInUse => return Err(StartError::AddressInUse(address)),
            // A machine without IPv6 still has the IPv4 address.
            Err(e) if address.is_ipv6() && !listeners.is_empty() => log::debug!("Not listening on {address}: {e}"),
            Err(e) => return Err(StartError::Io(format!("Could not listen on {address}: {e}"))),
        }
    }

    let (stop, stopped) = watch::channel(());
    let addresses = listeners.iter().filter_map(|l| l.local_addr().ok()).collect();
    let router = router(app);
    let listeners = listeners.into_iter().map(|listener| {
        let (router, mut stopped) = (router.clone(), stopped.clone());
        tokio::spawn(async move {
            // Fails when the sender is dropped, which is the signal.
            let stopped = async move { while stopped.changed().await.is_ok() {} };
            if let Err(error) = axum::serve(listener, router).with_graceful_shutdown(stopped).await {
                log::error!("The server stopped: {error}");
            }
        })
    });
    Ok(Server { addresses, listeners: listeners.collect(), stop })
}

impl Server {
    pub fn addresses(&self) -> &[SocketAddr] {
        &self.addresses
    }

    /// Stops accepting connections and waits for the running requests.
    pub async fn stop(self) {
        drop(self.stop);
        for listener in self.listeners {
            let _ = listener.await;
        }
    }
}

/// The addresses behind a URL such as `http://localhost:11434`. `localhost` is both loopback
/// addresses, `*` and `+` are all interfaces. Several URLs are separated by `;`.
pub fn listen_addresses(urls: &str) -> Result<Vec<SocketAddr>, String> {
    let mut addresses = Vec::new();
    for url in urls.split(';').map(str::trim).filter(|url| !url.is_empty()) {
        let invalid = || format!("'{url}' is not a valid ListenUrl. Use a form like http://localhost:11434.");
        let (host, port) = split_url(url).ok_or_else(invalid)?;
        let hosts: Vec<IpAddr> = match host {
            "localhost" => vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()],
            "*" | "+" => vec![Ipv4Addr::UNSPECIFIED.into(), Ipv6Addr::UNSPECIFIED.into()],
            _ => vec![host.parse().map_err(|_| invalid())?],
        };
        addresses.extend(hosts.into_iter().map(|host| SocketAddr::new(host, port)));
    }
    if addresses.is_empty() { Err("ListenUrl is empty.".into()) } else { Ok(addresses) }
}

fn split_url(url: &str) -> Option<(&str, u16)> {
    let authority = url.strip_prefix("http://")?.split('/').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => (host, port.parse().ok()?),
        _ => (authority, 80),
    };
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    Some((host, port))
}

/// The URL at which a client on this machine reaches a proxy with the given `ListenUrl`.
pub fn client_url(listen_url: &str) -> String {
    let url = listen_url.split(';').next().unwrap_or_default().trim().trim_end_matches('/');
    match split_url(url) {
        Some(("*" | "+" | "0.0.0.0" | "::", port)) => format!("http://localhost:{port}"),
        _ => url.into(),
    }
}

/// Whether a URL points to this machine only.
pub fn is_local(url: &str) -> bool {
    split_url(url).is_some_and(|(host, _)| {
        host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    })
}

/// Who answers at an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Occupant {
    AiProxy,
    Other,
    Nobody,
}

pub async fn occupant(url: &str) -> Occupant {
    let client = reqwest::Client::builder().timeout(Duration::from_secs(5)).no_proxy().build().unwrap_or_default();
    match client.get(url).send().await {
        Ok(response) => match response.text().await {
            Ok(text) if text == GREETING => Occupant::AiProxy,
            _ => Occupant::Other,
        },
        Err(error) if error.is_connect() => Occupant::Nobody,
        Err(_) => Occupant::Other,
    }
}
