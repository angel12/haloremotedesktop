//! Test harness for server accounts: an in-process server on its own
//! runtime, and "devices" (a registry each) that sign in to it.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use halo_core_vault::KdfParams;
use halo_server::testing::{TestServer, TestUser};
use halo_sync_http::Timing;

use crate::{ServerAccountListener, ServerSignIn, ServerSignedIn, TrustProblem, VaultRegistry};

pub(crate) struct Harness {
    pub(crate) server: TestServer,
    pub(crate) user: TestUser,
    // Last: the server's tasks run here.
    pub(crate) rt: tokio::runtime::Runtime,
}

impl Harness {
    pub(crate) fn new() -> Harness {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(TestServer::start());
        let user = rt.block_on(server.add_user("ada", "password-1"));
        Harness { server, user, rt }
    }

    pub(crate) fn sign_in_form(&self, device: &str) -> ServerSignIn {
        self.sign_in_form_for(&self.user, device)
    }

    pub(crate) fn sign_in_form_for(&self, user: &TestUser, device: &str) -> ServerSignIn {
        ServerSignIn {
            url: self.server.url(),
            username: user.username.clone(),
            password: user.password.clone(),
            totp: self.server.totp(user),
            device_name: device.into(),
            platform: "test".into(),
        }
    }

    /// Another user of the server.
    pub(crate) fn add_user(&self, username: &str) -> TestUser {
        self.rt
            .block_on(self.server.add_user(username, "password-1"))
    }

    /// `user` signs in on `device`.
    pub(crate) fn sign_in_as(&self, user: &TestUser, device: &Device) -> ServerSignedIn {
        let signed = device
            .registry
            .clone()
            .sign_in_to_server(self.sign_in_form_for(user, &device.name))
            .unwrap()
            .signed_in();
        signed.account.set_listener(Some(device.listener.clone()));
        signed
    }

    pub(crate) fn sign_in(&self, device: &Device) -> ServerSignedIn {
        let signed = device
            .registry
            .clone()
            .sign_in_to_server(self.sign_in_form(&device.name))
            .unwrap()
            .signed_in();
        signed.account.set_listener(Some(device.listener.clone()));
        signed
    }

    pub(crate) fn admin<F: std::future::Future>(&self, f: F) -> F::Output {
        self.rt.block_on(f)
    }
}

/// Records what the account tells Swift.
#[derive(Default)]
pub(crate) struct Recorder {
    pub(crate) tokens: Mutex<Vec<String>>,
    pub(crate) status: Mutex<u32>,
    pub(crate) vault_status: Mutex<Vec<String>>,
    pub(crate) gone: Mutex<Vec<String>>,
    pub(crate) members_changed: Mutex<Vec<String>>,
    /// `(entry id, done, total)` in the order reported.
    pub(crate) progress: Mutex<Vec<(String, u32, u32)>>,
    pub(crate) trust: Mutex<Vec<(String, TrustProblem)>>,
    /// `(entry id, record id)` of each refused change.
    pub(crate) forbidden: Mutex<Vec<(String, String)>>,
    /// `(entry id, usernames)` of each removal signed on the server's word.
    pub(crate) admin_removed: Mutex<Vec<(String, Vec<String>)>>,
    /// `(entry id, group names)` of each rule removal signed on the server's word.
    pub(crate) rules_removed: Mutex<Vec<(String, Vec<String>)>>,
    /// `(entry id, still to add)` in the order reported.
    pub(crate) grants_progress: Mutex<Vec<(String, u32)>>,
    /// `(entry id, username, reason)` of each refused pending grant.
    pub(crate) grants_refused: Mutex<Vec<(String, String, String)>>,
    /// `(entry id, usernames)` of each removal the directory caused.
    pub(crate) left_groups: Mutex<Vec<(String, Vec<String>)>>,
    /// Counts reported by `recovery_requests_changed`, in order.
    pub(crate) recovery_requests: Mutex<Vec<u32>>,
    /// Counts reported by `recovery_holders_changed`, in order.
    pub(crate) recovery_holders: Mutex<Vec<u32>>,
    /// Entry ids reported by `pending_recovers_changed`.
    pub(crate) pending_recovers: Mutex<Vec<String>>,
    /// States reported by `recovery_request_changed`.
    pub(crate) recovery_request: Mutex<Vec<crate::RecoveryRequestState>>,
    /// Entry ids reported by `recovery_turned_on`.
    pub(crate) recovery_on: Mutex<Vec<String>>,
    /// `(entry id, fingerprint)` of each `recovery_key_changed`.
    pub(crate) recovery_key_changed: Mutex<Vec<(String, String)>>,
    /// `(done, total)` of each `recovery_progress`.
    pub(crate) recovery_progress: Mutex<Vec<(u32, u32)>>,
    /// `(vault_id, message)` per `recovery_regrant_refused`.
    pub(crate) regrant_refused: Mutex<Vec<(String, String)>>,
    /// Makes `group_grants_progress` panic (a listener that misbehaves).
    pub(crate) panic_on_grants_progress: std::sync::atomic::AtomicBool,
}

impl ServerAccountListener for Recorder {
    fn save_refresh_token(&self, _account_id: String, token: String) -> bool {
        self.tokens.lock().unwrap().push(token);
        true
    }
    fn status_changed(&self, _account_id: String) {
        *self.status.lock().unwrap() += 1;
    }
    fn vault_status_changed(&self, entry_id: String) {
        self.vault_status.lock().unwrap().push(entry_id);
    }
    fn vault_gone(&self, entry_id: String) {
        self.gone.lock().unwrap().push(entry_id);
    }
    fn members_changed(&self, entry_id: String) {
        self.members_changed.lock().unwrap().push(entry_id);
    }
    fn rotation_progress(&self, entry_id: String, done: u32, total: u32) {
        self.progress.lock().unwrap().push((entry_id, done, total));
    }
    fn vault_trust_problem(&self, entry_id: String, problem: TrustProblem) {
        self.trust.lock().unwrap().push((entry_id, problem));
    }
    fn record_forbidden(&self, entry_id: String, record_id: String) {
        self.forbidden.lock().unwrap().push((entry_id, record_id));
    }
    fn members_removed_by_admin(&self, entry_id: String, usernames: Vec<String>) {
        self.admin_removed
            .lock()
            .unwrap()
            .push((entry_id, usernames));
    }
    fn group_rules_removed_by_admin(&self, entry_id: String, group_names: Vec<String>) {
        self.rules_removed
            .lock()
            .unwrap()
            .push((entry_id, group_names));
    }
    fn group_grants_progress(&self, entry_id: String, adding: u32) {
        if self
            .panic_on_grants_progress
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            panic!("the listener panicked");
        }
        self.grants_progress
            .lock()
            .unwrap()
            .push((entry_id, adding));
    }
    fn group_grant_refused(&self, entry_id: String, username: String, reason: String) {
        self.grants_refused
            .lock()
            .unwrap()
            .push((entry_id, username, reason));
    }
    fn members_left_groups(&self, entry_id: String, usernames: Vec<String>) {
        self.left_groups.lock().unwrap().push((entry_id, usernames));
    }
    fn recovery_requests_changed(&self, count: u32) {
        self.recovery_requests.lock().unwrap().push(count);
    }
    fn recovery_holders_changed(&self, count: u32) {
        self.recovery_holders.lock().unwrap().push(count);
    }
    fn pending_recovers_changed(&self, entry_id: String) {
        self.pending_recovers.lock().unwrap().push(entry_id);
    }
    fn recovery_request_changed(&self, state: crate::RecoveryRequestState) {
        self.recovery_request.lock().unwrap().push(state);
    }
    fn recovery_turned_on(&self, entry_id: String) {
        self.recovery_on.lock().unwrap().push(entry_id);
    }
    fn recovery_key_changed(&self, entry_id: String, fingerprint: String) {
        self.recovery_key_changed
            .lock()
            .unwrap()
            .push((entry_id, fingerprint));
    }
    fn recovery_progress(&self, done: u32, total: u32) {
        self.recovery_progress.lock().unwrap().push((done, total));
    }
    fn recovery_regrant_refused(&self, vault_id: String, message: String) {
        self.regrant_refused
            .lock()
            .unwrap()
            .push((vault_id, message));
    }
}

pub(crate) struct Device {
    pub(crate) name: String,
    pub(crate) dir: tempfile::TempDir,
    pub(crate) registry: Arc<VaultRegistry>,
    pub(crate) listener: Arc<Recorder>,
}

pub(crate) fn quick() -> Timing {
    Timing {
        push_quiet: Duration::from_millis(100),
        poll_interval: Duration::from_millis(300),
        backoff_initial: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        ready_timeout: Duration::from_secs(5),
        // Longer than the test server's 30 s pings, or an idle stream
        // would be dropped and reopened over and over.
        stream_idle: Duration::from_secs(45),
    }
}

impl Device {
    pub(crate) fn new(name: &str) -> Device {
        let dir = tempfile::tempdir().unwrap();
        let registry = open_registry(dir.path());
        Device {
            name: name.into(),
            dir,
            registry,
            listener: Arc::default(),
        }
    }

    /// The same folder opened again, as after a relaunch.
    pub(crate) fn relaunch(&mut self) {
        self.registry = open_registry(self.dir.path());
        self.listener = Arc::default();
    }
}

fn open_registry(root: &Path) -> Arc<VaultRegistry> {
    let registry = VaultRegistry::open_with_kdf(root, KdfParams::INSECURE_FOR_TESTS).unwrap();
    registry.set_server_timing(quick());
    registry
}

/// Waits up to 30 s for `cond`; slow CI runners need the headroom.
pub(crate) fn eventually(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
