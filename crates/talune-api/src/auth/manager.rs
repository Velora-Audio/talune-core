use super::device::{DeviceLogin, LoginCancel, LoginChallenge, LoginError, LoginFlow};
use super::external::ExternalLogin;
use super::Auth;
use crate::store::StoredTokens;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, Mutex as AsyncMutex};
use tokio::time::Instant;

const EVENT_CAPACITY: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    LoggedOut,
    Pending,
    LoggedIn,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginStatus {
    pub logged_in: bool,
    pub pending: Option<LoginChallenge>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginEvent {
    Pending { login_id: String },
    LoggedIn,
    LoggedOut,
    Failed { login_id: String, error: LoginError },
}

struct Pending {
    challenge: LoginChallenge,
    cancel: LoginCancel,
    deadline: Instant,
    external: Option<ExternalLogin>,
}

struct Shared {
    logged_in: bool,
    pending: Option<Pending>,
}

struct Inner {
    auth: Auth,
    shared: Mutex<Shared>,
    events: broadcast::Sender<LoginEvent>,
    gate: AsyncMutex<()>,
}

#[derive(Clone)]
pub struct LoginManager {
    inner: Arc<Inner>,
}

impl LoginManager {
    pub fn new(auth: Auth) -> Self {
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let inner = Arc::new(Inner {
            shared: Mutex::new(Shared {
                logged_in: auth.has_session(),
                pending: None,
            }),
            auth: auth.clone(),
            events,
            gate: AsyncMutex::new(()),
        });
        let weak = Arc::downgrade(&inner);
        auth.on_session_lost(Arc::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.session_lost();
            }
        }));
        Self { inner }
    }

    pub fn state(&self) -> LoginState {
        let shared = self.inner.lock();
        if shared.pending.is_some() {
            LoginState::Pending
        } else if shared.logged_in {
            LoginState::LoggedIn
        } else {
            LoginState::LoggedOut
        }
    }

    pub fn status(&self) -> LoginStatus {
        let shared = self.inner.lock();
        LoginStatus {
            logged_in: shared.logged_in,
            pending: shared
                .pending
                .as_ref()
                .map(|pending| pending.challenge.clone()),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LoginEvent> {
        self.inner.events.subscribe()
    }

    pub async fn login(&self, flow: LoginFlow) -> Result<LoginChallenge, LoginError> {
        let _gate = self.inner.gate.lock().await;
        if let Some(challenge) = self.inner.live_challenge() {
            return Ok(challenge);
        }
        match flow {
            LoginFlow::Device => self.start_device().await,
            LoginFlow::External => self.start_external().await,
        }
    }

    pub async fn complete_external(
        &self,
        login_id: &str,
        callback_url: &str,
    ) -> Result<(), LoginError> {
        let _gate = self.inner.gate.lock().await;
        let external = {
            let mut shared = self.inner.lock();
            let Some(pending) = shared.pending.as_mut() else {
                return Err(LoginError::Internal("login pendente não encontrado".into()));
            };
            if pending.challenge.login_id != login_id {
                return Err(LoginError::Internal("login pendente não encontrado".into()));
            }
            if pending.deadline <= Instant::now() {
                let expired = shared.pending.take();
                drop(shared);
                if let Some(expired) = expired {
                    self.inner.emit(LoginEvent::Failed {
                        login_id: expired.challenge.login_id,
                        error: LoginError::Expired,
                    });
                }
                return Err(LoginError::Expired);
            }
            pending
                .external
                .take()
                .ok_or_else(|| LoginError::Internal("login pendente não é external".into()))?
        };
        let result = external.finish(callback_url).await;
        self.inner.finish(login_id.to_owned(), result.clone());
        result.map(|_| ())
    }

    pub async fn cancel_login(&self) {
        let _gate = self.inner.gate.lock().await;
        let mut shared = self.inner.lock();
        if let Some(pending) = shared.pending.take() {
            pending.cancel.cancel();
            self.inner.emit(LoginEvent::Failed {
                login_id: pending.challenge.login_id,
                error: LoginError::Cancelled,
            });
        }
    }

    pub async fn logout(&self) -> Result<(), LoginError> {
        let _gate = self.inner.gate.lock().await;
        let cancelled = {
            let mut shared = self.inner.lock();
            shared
                .pending
                .take()
                .inspect(|pending| pending.cancel.cancel())
        };
        let result = self.inner.auth.end_session().await;

        let mut shared = self.inner.lock();
        match result {
            Ok(()) => {
                let was_logged_in = std::mem::take(&mut shared.logged_in);
                if cancelled.is_some() || was_logged_in {
                    self.inner.emit(LoginEvent::LoggedOut);
                }
                Ok(())
            }
            Err(error) => {
                if let Some(pending) = cancelled {
                    self.inner.emit(LoginEvent::Failed {
                        login_id: pending.challenge.login_id,
                        error: LoginError::Cancelled,
                    });
                }
                Err(LoginError::Internal(error.to_string()))
            }
        }
    }

    async fn start_device(&self) -> Result<LoginChallenge, LoginError> {
        let login = self.inner.auth.start_device_login().await?;
        let challenge = login.challenge().clone();
        let cancel = LoginCancel::new();
        {
            let mut shared = self.inner.lock();
            if let Some(stale) = shared.pending.take() {
                stale.cancel.cancel();
                self.inner.emit(LoginEvent::Failed {
                    login_id: stale.challenge.login_id,
                    error: LoginError::Expired,
                });
            }
            shared.pending = Some(Pending {
                challenge: challenge.clone(),
                cancel: cancel.clone(),
                deadline: login.deadline(),
                external: None,
            });
            self.inner.emit(LoginEvent::Pending {
                login_id: challenge.login_id.clone(),
            });
        }
        let inner = self.inner.clone();
        tokio::spawn(async move { inner.run(login, cancel).await });
        Ok(challenge)
    }

    async fn start_external(&self) -> Result<LoginChallenge, LoginError> {
        let redirect = self.inner.auth.config().redirect_uri.clone();
        let login = self.inner.auth.start_external_login(&redirect).await?;
        let challenge = login.challenge().clone();
        {
            let mut shared = self.inner.lock();
            if let Some(stale) = shared.pending.take() {
                stale.cancel.cancel();
                self.inner.emit(LoginEvent::Failed {
                    login_id: stale.challenge.login_id,
                    error: LoginError::Expired,
                });
            }
            shared.pending = Some(Pending {
                challenge: challenge.clone(),
                cancel: LoginCancel::new(),
                deadline: login.deadline(),
                external: Some(login),
            });
            self.inner.emit(LoginEvent::Pending {
                login_id: challenge.login_id.clone(),
            });
        }
        Ok(challenge)
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn emit(&self, event: LoginEvent) {
        let _ = self.events.send(event);
    }

    fn live_challenge(&self) -> Option<LoginChallenge> {
        let shared = self.lock();
        shared
            .pending
            .as_ref()
            .filter(|pending| pending.deadline > Instant::now())
            .map(|pending| pending.challenge.clone())
    }

    fn session_lost(&self) {
        let mut shared = self.lock();
        if std::mem::take(&mut shared.logged_in) {
            self.emit(LoginEvent::LoggedOut);
        }
    }

    async fn run(&self, login: DeviceLogin, cancel: LoginCancel) {
        let login_id = login.challenge().login_id.clone();
        let result = login.poll(&cancel).await;
        self.finish(login_id, result);
    }

    fn finish(&self, login_id: String, result: Result<StoredTokens, LoginError>) {
        let mut shared = self.lock();
        let current = shared
            .pending
            .as_ref()
            .is_some_and(|pending| pending.challenge.login_id == login_id);
        if !current {
            return;
        }
        shared.pending = None;
        let outcome = result.and_then(|tokens| {
            self.auth
                .accept_tokens(tokens)
                .map_err(|error| LoginError::Internal(error.to_string()))
        });
        match outcome {
            Ok(_) => {
                shared.logged_in = true;
                self.emit(LoginEvent::LoggedIn);
            }
            Err(error) => self.emit(LoginEvent::Failed { login_id, error }),
        }
    }
}
