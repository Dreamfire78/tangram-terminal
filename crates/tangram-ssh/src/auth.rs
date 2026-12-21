//! Authentication in the configured order: agent and key files (`publickey`),
//! `keyboard-interactive`, `password`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::AgentIdentity;
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKey};
use russh::{MethodKind, Signer};

use crate::agent;
use crate::connection::{ClientHandler, map_russh_error};
use crate::error::{
    AgentProblem, AuthIssue, CredentialKind as What, DisconnectReason, KeyFileProblem, LostCause,
    NeedsInput, SshWarning,
};
use crate::keyfile::{self, PemEncryption, Probe};
use crate::manager::Prompter;
use crate::params::{AuthMethod, HostParams, KeyOrigin};
use crate::ppk::{self, Ppk, PpkFile};
use crate::prompt::{KbdPrompt, PromptAnswer, PromptKind, Secret};
use crate::stored::{
    Candidate, Slot, is_password_question, passphrase_description, passphrase_key,
    password_description, password_key,
};

/// Upper bound for keyboard-interactive rounds within one attempt (protects against servers that
/// ask forever).
const MAX_KBD_ROUNDS: u32 = 10;

/// What the attempts found, for the error message.
#[derive(Default)]
struct Notes {
    keys_offered: usize,
    /// Key files that could not be used, with the reason (part of the error message).
    unusable: Vec<(PathBuf, KeyFileProblem)>,
    agent_problem: Option<AgentProblem>,
    not_allowed: Vec<AuthMethod>,
    password_wrong: bool,
    kbd_failed: bool,
    needs: Option<NeedsInput>,
}

impl Notes {
    fn issues(&self, params: &HostParams) -> Vec<AuthIssue> {
        let mut issues = Vec::new();
        if self.not_allowed.contains(&AuthMethod::PublicKey) {
            issues.push(AuthIssue::KeyNotAllowed);
        } else if params.pubkey_authentication {
            if self.keys_offered == 0 {
                // Unusable key files explain themselves below.
                if self.unusable.is_empty() || self.agent_problem.is_some() {
                    issues.push(AuthIssue::NoKey {
                        agent: self.agent_problem.clone(),
                    });
                }
            } else {
                issues.push(AuthIssue::NoMatchingKey {
                    tried: self.keys_offered,
                });
            }
        }
        for (file, problem) in &self.unusable {
            issues.push(AuthIssue::KeyFile {
                file: file.clone(),
                problem: problem.clone(),
            });
        }
        if self.password_wrong {
            issues.push(AuthIssue::PasswordWrong);
        }
        if self.kbd_failed {
            issues.push(AuthIssue::KeyboardInteractiveFailed);
        }
        let pw_tried = self.password_wrong || self.kbd_failed;
        let pw_blocked = self.not_allowed.contains(&AuthMethod::Password)
            && (self.not_allowed.contains(&AuthMethod::KeyboardInteractive)
                || !params.kbd_interactive_authentication);
        if !pw_tried && pw_blocked {
            issues.push(AuthIssue::PasswordNotAllowed);
        }
        if issues.is_empty() {
            issues.push(AuthIssue::NoMethodAllowed);
        }
        issues
    }
}

enum Outcome {
    Success,
    Failed { remaining: Vec<MethodKind> },
}

fn outcome(r: AuthResult) -> Outcome {
    match r {
        AuthResult::Success => Outcome::Success,
        AuthResult::Failure {
            remaining_methods, ..
        } => Outcome::Failed {
            remaining: remaining_methods.to_vec(),
        },
    }
}

fn kind_of(m: AuthMethod) -> MethodKind {
    match m {
        AuthMethod::PublicKey => MethodKind::PublicKey,
        AuthMethod::KeyboardInteractive => MethodKind::KeyboardInteractive,
        AuthMethod::Password => MethodKind::Password,
    }
}

type H = Handle<ClientHandler>;

pub(crate) struct AuthCtx<'a> {
    pub(crate) params: &'a HostParams,
    pub(crate) prompter: &'a Prompter,
    pub(crate) label: &'a str,
    pub(crate) keepalive_after: std::time::Duration,
}

impl AuthCtx<'_> {
    fn err(&self, e: russh::Error) -> DisconnectReason {
        map_russh_error(&e, self.keepalive_after)
    }

    /// The stored passwords of this host (named secret, remembered entry).
    async fn password_slot(&self) -> Slot {
        Slot::load(
            self.prompter.secrets.clone(),
            What::Password,
            self.params.password_secret.as_deref(),
            password_key(self.params),
            password_description(self.params),
            &|t| self.prompter.warn(t),
        )
        .await
    }

    /// The password slot of this login, read on first use.
    async fn password_slot_in<'s>(&self, cell: &'s mut Option<Slot>) -> &'s mut Slot {
        let slot = match cell.take() {
            Some(slot) => slot,
            None => self.password_slot().await,
        };
        cell.insert(slot)
    }
}

/// How a password or passphrase was given.
enum Given {
    /// A stored value.
    Stored(Candidate),
    /// Typed into the dialog, with the state of the "merken" checkbox.
    Typed { value: Secret, remember: bool },
}

impl Given {
    fn value(&self) -> &Secret {
        match self {
            Given::Stored(c) => &c.value,
            Given::Typed { value, .. } => value,
        }
    }

    /// The value was accepted: remember a typed one (checkbox), keep a stored one for a later
    /// round of the same step.
    async fn accepted(self, slot: &mut Slot, ctx: &AuthCtx<'_>) {
        match self {
            Given::Stored(c) => slot.put_back(c),
            Given::Typed { value, remember } => {
                slot.typed_accepted(&value, remember, &|t| ctx.prompter.warn(t))
                    .await;
            }
        }
    }

    /// The value was refused: a stored one is not tried again (and the dialog says so).
    fn refused(self, slot: &mut Slot) {
        if let Given::Stored(c) = self {
            slot.refused(c.source);
        }
    }
}

/// Authenticates `handle`. `Err` carries the reason (auth failed, cancelled, input needed, …).
pub(crate) async fn authenticate(
    handle: &mut H,
    ctx: &AuthCtx<'_>,
) -> Result<(), DisconnectReason> {
    let user = ctx.params.user.clone();
    let mut server: Vec<MethodKind> = match handle
        .authenticate_none(user.clone())
        .await
        .map_err(|e| ctx.err(e))?
    {
        AuthResult::Success => return Ok(()),
        AuthResult::Failure {
            remaining_methods, ..
        } => remaining_methods.to_vec(),
    };
    let mut notes = Notes::default();
    let mut order: Vec<AuthMethod> = Vec::new();
    for m in &ctx.params.preferred_auth {
        if !order.contains(m) {
            order.push(*m);
        }
    }
    // Read only when a password method is tried (key logins never touch the store).
    let mut pw_slot: Option<Slot> = None;
    for method in order {
        if !ctx.params.method_enabled(method) {
            continue;
        }
        if !server.contains(&kind_of(method)) {
            notes.not_allowed.push(method);
            continue;
        }
        let result = match method {
            AuthMethod::PublicKey => publickey(handle, ctx, &mut notes).await?,
            AuthMethod::KeyboardInteractive => {
                let slot = ctx.password_slot_in(&mut pw_slot).await;
                keyboard_interactive(handle, ctx, &mut notes, slot).await?
            }
            AuthMethod::Password => {
                let slot = ctx.password_slot_in(&mut pw_slot).await;
                password(handle, ctx, &mut notes, slot).await?
            }
        };
        match result {
            Outcome::Success => return Ok(()),
            Outcome::Failed { remaining } => {
                if !remaining.is_empty() {
                    server = remaining;
                }
            }
        }
        if handle.is_closed() {
            return Err(DisconnectReason::ConnectionLost {
                cause: LostCause::ClosedDuringLogin,
            });
        }
    }
    if let Some(n) = notes.needs.take() {
        return Err(DisconnectReason::NeedsInput(n));
    }
    Err(DisconnectReason::AuthFailed {
        host: ctx.label.to_owned(),
        issues: notes.issues(ctx.params),
    })
}

/// Records "input needed" (no-prompts mode) and lets other methods continue; other errors end
/// the attempt.
fn soft(e: DisconnectReason, notes: &mut Notes) -> Result<(), DisconnectReason> {
    match e {
        DisconnectReason::NeedsInput(n) => {
            notes.needs.get_or_insert(n);
            Ok(())
        }
        other => Err(other),
    }
}

enum Material {
    Plain(PrivateKey),
    EncryptedOpenSsh(PrivateKey),
    /// Legacy PEM encryption russh decrypts (RSA, AES-128-CBC).
    EncryptedPem(String),
    /// Encrypted PKCS#8: probed on a blocking thread before asking ([`keyfile::probe_pkcs8`]).
    EncryptedPkcs8(String),
    /// PuTTY key file: decrypted on a blocking thread (Argon2 may take a moment).
    EncryptedPpk(Arc<PpkFile>),
}

struct KeyFile {
    path: PathBuf,
    public: Option<PublicKey>,
    material: Material,
}

/// Reads a key file. `None`: missing, unreadable or no key (skipped quietly, as OpenSSH does);
/// `Some(Err)`: a recognised key file that cannot be used (reported).
fn load_key_file(path: &Path) -> Option<Result<KeyFile, KeyFileProblem>> {
    let text = std::fs::read_to_string(path).ok()?;
    if ppk::is_ppk(&text) {
        let text = zeroize::Zeroizing::new(text);
        return Some(ppk::read(&text).map(|p| match p {
            Ppk::Plain(key) => KeyFile {
                path: path.to_owned(),
                public: Some(key.public_key().clone()),
                material: Material::Plain(*key),
            },
            Ppk::Encrypted(file) => KeyFile {
                path: path.to_owned(),
                public: Some(file.public.clone()),
                material: Material::EncryptedPpk(Arc::new(file)),
            },
        }));
    }
    load_other_key_file(path, text)
}

/// The public key next to an encrypted key file (`<file>.pub`), if there is one.
fn public_beside(path: &Path) -> Option<PublicKey> {
    let mut pub_path = path.as_os_str().to_owned();
    pub_path.push(".pub");
    russh::keys::load_public_key(PathBuf::from(pub_path)).ok()
}

fn load_other_key_file(path: &Path, text: String) -> Option<Result<KeyFile, KeyFileProblem>> {
    let encrypted = |material| {
        Some(Ok(KeyFile {
            path: path.to_owned(),
            public: public_beside(path),
            material,
        }))
    };
    match keyfile::pem_encryption(&text) {
        PemEncryption::None => {}
        PemEncryption::Pkcs8 => return encrypted(Material::EncryptedPkcs8(text)),
        PemEncryption::Legacy => return encrypted(Material::EncryptedPem(text)),
        PemEncryption::LegacyUnsupported { kind, cipher } => {
            return Some(Err(KeyFileProblem::PemEncryption { kind, cipher }));
        }
    }
    if text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let key = PrivateKey::from_openssh(text.trim()).ok()?;
        let public = Some(key.public_key().clone());
        let material = if key.is_encrypted() {
            Material::EncryptedOpenSsh(key)
        } else {
            Material::Plain(key)
        };
        return Some(Ok(KeyFile {
            path: path.to_owned(),
            public,
            material,
        }));
    }
    match russh::keys::decode_secret_key(&text, None) {
        Ok(key) => Some(Ok(KeyFile {
            path: path.to_owned(),
            public: Some(key.public_key().clone()),
            material: Material::Plain(key),
        })),
        // Legacy encryption is recognised above; this is a fallback for headers written
        // differently.
        Err(russh::keys::Error::KeyIsEncrypted) => encrypted(Material::EncryptedPem(text)),
        Err(_) => None,
    }
}

/// Signer that never signs: a server asking for the signature has accepted the key
/// (`USERAUTH_PK_OK`). Used to ask for a passphrase only for keys the server would take.
struct ProbeSigner;

#[derive(Debug)]
enum ProbeError {
    Accepted,
    Send,
}

impl From<russh::SendError> for ProbeError {
    fn from(_: russh::SendError) -> Self {
        ProbeError::Send
    }
}

impl Signer for ProbeSigner {
    type Error = ProbeError;

    #[allow(clippy::manual_async_fn)]
    fn auth_sign(
        &mut self,
        _key: &AgentIdentity,
        _hash_alg: Option<HashAlg>,
        _to_sign: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, Self::Error>> + Send {
        async { Err(ProbeError::Accepted) }
    }
}

async fn rsa_hash(
    handle: &H,
    cache: &mut Option<Option<HashAlg>>,
    key: &PublicKey,
) -> Option<HashAlg> {
    if !key.algorithm().is_rsa() {
        return None;
    }
    if cache.is_none() {
        *cache = Some(
            handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten(),
        );
    }
    cache.flatten()
}

async fn publickey(
    handle: &mut H,
    ctx: &AuthCtx<'_>,
    notes: &mut Notes,
) -> Result<Outcome, DisconnectReason> {
    let user = ctx.params.user.clone();
    let mut files: Vec<KeyFile> = Vec::new();
    let approvals = ctx.prompter.key_approvals.clone();
    let approved = |p: &Path| approvals.as_ref().is_some_and(|a| a.is_approved(p));
    // `is_plain_local` runs synchronously here on purpose: it only reads text, the drive table
    // (`GetDriveTypeW`, which answers from the mounted-volume data and does not open the path or contact a
    // server, so a network drive that hangs does not block it) and, for local paths, `symlink_metadata` /
    // `read_link` of the folders on the way, which never follow a link. Nothing here waits for a network
    // server; the key file itself is read right below with a plain blocking read in the same async context.
    // Caveat, not covered: a `subst` drive to a share counts as a fixed drive and its folders are looked at.

    for (p, gate) in plan_key_files(
        ctx.params,
        &approved,
        &tangram_base::netpath::is_plain_local,
    ) {
        if let KeyGate::Ask(origin) = gate {
            // Without prompts the key file is left out and the other ways are tried.
            match ask_key_file(ctx, &p, origin).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => {
                    soft(e, notes)?;
                    continue;
                }
            }
            if let Some(a) = &approvals {
                a.approve(&p);
            }
        }
        match load_key_file(&p) {
            Some(Ok(f)) => files.push(f),
            Some(Err(problem)) => unusable(ctx, notes, p, problem),
            None => {}
        }
    }
    let mut tried: Vec<PublicKey> = Vec::new();
    let mut rsa_cache: Option<Option<HashAlg>> = None;
    let mut last = Outcome::Failed {
        remaining: Vec::new(),
    };

    // 1. Agent keys (with IdentitiesOnly only those matching a configured file).
    match agent::connect(&ctx.params.identity_agent).await {
        Ok(Some(mut agent)) => {
            if let Some(binding) = handle.agent_session_binding() {
                // Destination-constrained keys need this; agents without support just refuse.
                let _ =
                    tokio::time::timeout(agent::AGENT_TIMEOUT, agent.bind_session(binding, false))
                        .await;
            }
            let ids = tokio::time::timeout(agent::AGENT_TIMEOUT, agent.request_identities()).await;
            match ids {
                Ok(Ok(ids)) => {
                    for id in ids {
                        let AgentIdentity::PublicKey { key, .. } = id else {
                            continue;
                        };
                        if ctx.params.identities_only
                            && !files.iter().any(|f| {
                                f.public
                                    .as_ref()
                                    .is_some_and(|p| p.key_data() == key.key_data())
                            })
                        {
                            continue;
                        }
                        if tried.iter().any(|t| t.key_data() == key.key_data()) {
                            continue;
                        }
                        tried.push(key.clone());
                        notes.keys_offered += 1;
                        let hash = rsa_hash(handle, &mut rsa_cache, &key).await;
                        match handle
                            .authenticate_publickey_with(user.clone(), key, hash, &mut agent)
                            .await
                        {
                            Ok(r) => match outcome(r) {
                                Outcome::Success => return Ok(Outcome::Success),
                                f => last = f,
                            },
                            // The agent could not sign (key needs confirmation, removed, ...).
                            Err(_) => continue,
                        }
                    }
                }
                Ok(Err(e)) => notes.agent_problem = Some(AgentProblem::Failed(e.to_string())),
                Err(_) => notes.agent_problem = Some(AgentProblem::NotResponding),
            }
        }
        Ok(None) => {}
        Err(problem) => notes.agent_problem = Some(problem),
    }

    // 2. Key files.
    for file in files {
        if let Some(p) = &file.public
            && tried.iter().any(|t| t.key_data() == p.key_data())
        {
            continue;
        }
        if let Some(p) = &file.public {
            tried.push(p.clone());
        }
        let public_for_hash = match (&file.public, &file.material) {
            (Some(p), _) => Some(p.clone()),
            (None, Material::Plain(k)) => Some(k.public_key().clone()),
            _ => None,
        };
        let hash = match &public_for_hash {
            Some(p) => rsa_hash(handle, &mut rsa_cache, p).await,
            None => None,
        };
        let key = match file.material {
            Material::Plain(k) => k,
            Material::EncryptedOpenSsh(_)
            | Material::EncryptedPem(_)
            | Material::EncryptedPkcs8(_)
            | Material::EncryptedPpk(_) => {
                if let Some(p) = &file.public {
                    // Ask for the passphrase only if the server would accept the key.
                    match handle
                        .authenticate_publickey_with(
                            user.clone(),
                            p.clone(),
                            hash,
                            &mut ProbeSigner,
                        )
                        .await
                    {
                        Err(ProbeError::Accepted) => {}
                        Ok(r) => {
                            notes.keys_offered += 1;
                            last = outcome(r);
                            continue;
                        }
                        Err(ProbeError::Send) => {
                            return Err(DisconnectReason::ConnectionLost {
                                cause: LostCause::LostDuringLogin,
                            });
                        }
                    }
                }
                match decrypt_with_prompt(&file.path, &file.material, ctx).await {
                    Ok(Ok(k)) => k,
                    Ok(Err(problem)) => {
                        unusable(ctx, notes, file.path, problem);
                        continue;
                    }
                    Err(e) => {
                        soft(e, notes)?;
                        continue;
                    }
                }
            }
        };
        notes.keys_offered += 1;
        let hash = rsa_hash(handle, &mut rsa_cache, key.public_key()).await;
        let r = handle
            .authenticate_publickey(
                user.clone(),
                PrivateKeyWithHashAlg::new(Arc::new(key), hash),
            )
            .await
            .map_err(|e| ctx.err(e))?;
        match outcome(r) {
            Outcome::Success => return Ok(Outcome::Success),
            f => last = f,
        }
    }
    Ok(last)
}

/// What happens to a key file before anything touches it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyGate {
    /// Open it: entered by the user (or a default key), certainly on this computer, or approved.
    Open,
    /// From a team file or an import and not certainly on this computer: ask first (opening a network path signs
    /// in to that computer with the account of the user).
    Ask(KeyOrigin),
}

/// The key files of an attempt in order, each with its [`KeyGate`]. Only the texts of the paths are looked at
/// (`plain_local`: `tangram_base::netpath::is_plain_local`, which reads the drive table and local links but never
/// the path itself); `approved` asks the remembered answers.
pub(crate) fn plan_key_files(
    params: &HostParams,
    approved: &dyn Fn(&Path) -> bool,
    plain_local: &dyn Fn(&str) -> bool,
) -> Vec<(PathBuf, KeyGate)> {
    params
        .effective_identity_files()
        .into_iter()
        .map(|p| {
            let gate = match params.foreign_origin(&p) {
                Some(origin) if !plain_local(&p.to_string_lossy()) && !approved(&p) => {
                    KeyGate::Ask(origin)
                }
                _ => KeyGate::Open,
            };
            (p, gate)
        })
        .collect()
}

/// Asks whether the key file `path` of a team file or an import may be opened. `Ok(false)`: leave it out of this
/// attempt. Without prompts: `Err(NeedsInput::ForeignKeyFile)`.
async fn ask_key_file(
    ctx: &AuthCtx<'_>,
    path: &Path,
    origin: KeyOrigin,
) -> Result<bool, DisconnectReason> {
    let answer = ctx
        .prompter
        .ask(
            ctx.label,
            PromptKind::ForeignKeyFile {
                key_file: path.to_owned(),
                origin,
                server: tangram_base::netpath::server_of(&path.to_string_lossy()),
            },
            NeedsInput::ForeignKeyFile(path.to_owned()),
            None,
        )
        .await?;
    match answer {
        PromptAnswer::KeyFile(open) => Ok(open),
        _ => Err(DisconnectReason::Cancelled),
    }
}

/// Records a key file that cannot be used. A warning (also after a successful sign-in) only for
/// configured key files: default keys that merely lie around show up in the error message alone.
fn unusable(ctx: &AuthCtx<'_>, notes: &mut Notes, file: PathBuf, problem: KeyFileProblem) {
    let configured = !ctx.params.identity_files.is_empty();
    if configured && problem != KeyFileProblem::PassphraseWrong {
        ctx.prompter.warn(SshWarning::KeyFileUnusable {
            file: file.clone(),
            problem: problem.clone(),
        });
    }
    notes.unusable.push((file, problem));
}

fn decrypt(material: &Material, passphrase: &str) -> Option<PrivateKey> {
    match material {
        Material::EncryptedOpenSsh(k) => k.decrypt(passphrase).ok(),
        Material::EncryptedPem(text) | Material::EncryptedPkcs8(text) => {
            russh::keys::decode_secret_key(text, Some(passphrase)).ok()
        }
        Material::EncryptedPpk(f) => f.decode(Some(passphrase)),
        Material::Plain(k) => Some(k.clone()),
    }
}

/// [`decrypt`], with the key derivation of PuTTY files (Argon2, bounded by `ppk`) and PKCS#8
/// files (PBKDF2 or scrypt) on a blocking thread so the connections on the runtime are not held
/// up.
async fn decrypt_async(material: &Material, passphrase: &str) -> Option<PrivateKey> {
    let passphrase = zeroize::Zeroizing::new(passphrase.to_owned());
    match material {
        Material::EncryptedPpk(f) => {
            let f = Arc::clone(f);
            tokio::task::spawn_blocking(move || f.decode(Some(passphrase.as_str())))
                .await
                .ok()
                .flatten()
        }
        Material::EncryptedPkcs8(text) => {
            let text = text.clone();
            tokio::task::spawn_blocking(move || {
                russh::keys::decode_secret_key(&text, Some(passphrase.as_str())).ok()
            })
            .await
            .ok()
            .flatten()
        }
        _ => decrypt(material, &passphrase),
    }
}

/// [`keyfile::probe_pkcs8`] on a blocking thread (key derivation). Anything else needs the
/// passphrase.
async fn probe_async(material: &Material) -> Probe {
    let Material::EncryptedPkcs8(text) = material else {
        return Probe::NeedsPassphrase;
    };
    let text = text.clone();
    tokio::task::spawn_blocking(move || keyfile::probe_pkcs8(&text))
        .await
        .unwrap_or(Probe::NeedsPassphrase)
}

/// Decrypts a key file: with the stored passphrases first (named secret, remembered entry),
/// then by asking (up to `number_of_password_prompts` times). `Ok(Err)`: the file cannot be
/// used (scheme not supported, or gave up after too many wrong passphrases).
async fn decrypt_with_prompt(
    path: &Path,
    material: &Material,
    ctx: &AuthCtx<'_>,
) -> Result<Result<PrivateKey, KeyFileProblem>, DisconnectReason> {
    match probe_async(material).await {
        Probe::Key(k) => return Ok(Ok(*k)),
        Probe::NeedsPassphrase => {}
        Probe::Unsupported(e) => return Ok(Err(KeyFileProblem::Pkcs8Encryption(e))),
    }
    let warn = |t: SshWarning| ctx.prompter.warn(t);
    let mut slot = Slot::load(
        ctx.prompter.secrets.clone(),
        What::Passphrase,
        ctx.params.passphrase_secret.as_deref(),
        passphrase_key(path),
        passphrase_description(path),
        &warn,
    )
    .await;
    let attempts = ctx.params.number_of_password_prompts.max(1);
    let mut asked = 0;
    loop {
        if let Some(c) = slot.next() {
            if let Some(k) = decrypt_async(material, c.value.expose()).await {
                return Ok(Ok(k));
            }
            slot.refused(c.source);
            continue;
        }
        if asked >= attempts {
            return Ok(Err(KeyFileProblem::PassphraseWrong));
        }
        let retry = asked > 0;
        asked += 1;
        let answer = ctx
            .prompter
            .ask(
                ctx.label,
                PromptKind::Passphrase {
                    key_file: path.to_owned(),
                    retry,
                },
                NeedsInput::Passphrase(path.to_owned()),
                Some(slot.offer()),
            )
            .await?;
        let PromptAnswer::Secret(secret, remember) = answer else {
            return Err(DisconnectReason::Cancelled);
        };
        if let Some(k) = decrypt_async(material, secret.expose()).await {
            slot.typed_accepted(&secret, remember, &warn).await;
            return Ok(Ok(k));
        }
    }
}

async fn password(
    handle: &mut H,
    ctx: &AuthCtx<'_>,
    notes: &mut Notes,
    slot: &mut Slot,
) -> Result<Outcome, DisconnectReason> {
    let attempts = ctx.params.number_of_password_prompts.max(1);
    let mut asked = 0;
    let mut last = Outcome::Failed {
        remaining: Vec::new(),
    };
    loop {
        let given = match slot.next() {
            Some(c) => Given::Stored(c),
            None => {
                if asked >= attempts {
                    break;
                }
                let retry = asked > 0;
                asked += 1;
                let answer = ctx
                    .prompter
                    .ask(
                        ctx.label,
                        PromptKind::Password {
                            user: ctx.params.user.clone(),
                            retry,
                        },
                        NeedsInput::Password,
                        Some(slot.offer()),
                    )
                    .await;
                let answer = match answer {
                    Ok(a) => a,
                    Err(e) => {
                        soft(e, notes)?;
                        return Ok(last);
                    }
                };
                let PromptAnswer::Secret(value, remember) = answer else {
                    return Err(DisconnectReason::Cancelled);
                };
                Given::Typed { value, remember }
            }
        };
        let r = handle
            .authenticate_password(ctx.params.user.clone(), given.value().expose())
            .await
            .map_err(|e| ctx.err(e))?;
        match r {
            AuthResult::Success => {
                given.accepted(slot, ctx).await;
                return Ok(Outcome::Success);
            }
            AuthResult::Failure {
                remaining_methods,
                partial_success,
            } => {
                let remaining = remaining_methods.to_vec();
                let again = !partial_success && remaining.contains(&MethodKind::Password);
                if partial_success {
                    // The password was right; the server wants another method as well.
                    given.accepted(slot, ctx).await;
                } else {
                    notes.password_wrong = true;
                    given.refused(slot);
                }
                last = Outcome::Failed { remaining };
                if !again {
                    break;
                }
            }
        }
    }
    Ok(last)
}

async fn keyboard_interactive(
    handle: &mut H,
    ctx: &AuthCtx<'_>,
    notes: &mut Notes,
    slot: &mut Slot,
) -> Result<Outcome, DisconnectReason> {
    // Rounds answered with a stored password do not count as asking.
    let attempts = ctx.params.number_of_password_prompts.max(1) + slot.pending_len() as u32;
    let mut last = Outcome::Failed {
        remaining: Vec::new(),
    };
    // The password of the last round; judged by what the server does next.
    let mut pw_given: Option<Given> = None;
    for attempt in 0..attempts {
        let mut resp = handle
            .authenticate_keyboard_interactive_start(ctx.params.user.clone(), None)
            .await
            .map_err(|e| ctx.err(e))?;
        let mut rounds = 0;
        let mut answered = false;
        loop {
            match resp {
                KeyboardInteractiveAuthResponse::Success => {
                    if let Some(g) = pw_given.take() {
                        g.accepted(slot, ctx).await;
                    }
                    return Ok(Outcome::Success);
                }
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    let remaining = remaining_methods.to_vec();
                    if partial_success {
                        if let Some(g) = pw_given.take() {
                            g.accepted(slot, ctx).await;
                        }
                        return Ok(Outcome::Failed { remaining });
                    }
                    if let Some(g) = pw_given.take() {
                        g.refused(slot);
                    }
                    notes.kbd_failed |= answered;
                    let again = remaining.contains(&MethodKind::KeyboardInteractive);
                    last = Outcome::Failed { remaining };
                    // Retry only after a real answer was rejected (wrong code); a server that
                    // refuses without asking will not change its mind.
                    if !again || !answered {
                        return Ok(last);
                    }
                    break;
                }
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    rounds += 1;
                    if rounds > MAX_KBD_ROUNDS {
                        notes.kbd_failed = true;
                        return Ok(last);
                    }
                    let password_round = prompts.len() == 1
                        && is_password_question(&prompts[0].prompt, prompts[0].echo);
                    // A new question after the password: the password was right, unless the
                    // server asks for the password again.
                    if let Some(g) = pw_given.take() {
                        if password_round {
                            g.refused(slot);
                        } else {
                            g.accepted(slot, ctx).await;
                        }
                    }
                    let stored = if password_round { slot.next() } else { None };
                    let responses: Vec<String> = if let Some(c) = stored {
                        answered = true;
                        let v = vec![c.value.expose().to_owned()];
                        pw_given = Some(Given::Stored(c));
                        v
                    } else if prompts.is_empty() {
                        Vec::new()
                    } else {
                        let prompts: Vec<KbdPrompt> = prompts
                            .into_iter()
                            .map(|p| KbdPrompt {
                                text: p.prompt,
                                echo: p.echo,
                            })
                            .collect();
                        let n = prompts.len();
                        let answer = ctx
                            .prompter
                            .ask(
                                ctx.label,
                                PromptKind::KeyboardInteractive {
                                    name,
                                    instructions,
                                    prompts,
                                    retry: attempt > 0,
                                },
                                NeedsInput::KeyboardInteractive,
                                password_round.then(|| slot.offer()),
                            )
                            .await;
                        let answer = match answer {
                            Ok(a) => a,
                            Err(e) => {
                                soft(e, notes)?;
                                return Ok(last);
                            }
                        };
                        let PromptAnswer::Responses(r, remember) = answer else {
                            return Err(DisconnectReason::Cancelled);
                        };
                        answered = true;
                        if password_round && let Some(first) = r.first() {
                            pw_given = Some(Given::Typed {
                                value: first.clone(),
                                remember,
                            });
                        }
                        let mut v: Vec<String> = r.iter().map(|s| s.expose().to_owned()).collect();
                        v.resize(n, String::new());
                        v
                    };
                    resp = handle
                        .authenticate_keyboard_interactive_respond(responses)
                        .await
                        .map_err(|e| ctx.err(e))?;
                }
            }
        }
    }
    Ok(last)
}

#[cfg(test)]
mod gate_tests {
    use super::*;
    use crate::params::ForeignKeyFile;
    use std::cell::RefCell;

    fn params(files: &[&str], foreign: &[(&str, KeyOrigin)]) -> HostParams {
        let mut p = HostParams::new("h");
        p.identity_files = files.iter().map(PathBuf::from).collect();
        p.foreign_identity_files = foreign
            .iter()
            .map(|(f, origin)| ForeignKeyFile {
                path: PathBuf::from(f),
                origin: *origin,
            })
            .collect();
        p
    }

    #[test]
    fn foreign_key_files_off_this_computer_are_asked_for_first() {
        let net = r"\\tangram-nonexistent-srv\share\k";
        let p = params(
            &[
                net,
                r"C:\Keys\team",
                r"\\own\share\k",
                "//srv/share/imported",
            ],
            &[
                (net, KeyOrigin::TeamFile),
                (r"C:\Keys\team", KeyOrigin::TeamFile),
                ("//srv/share/imported", KeyOrigin::Import),
            ],
        );
        // The paths the check was asked about: only the text is used.
        let seen = RefCell::new(Vec::new());
        let local = |s: &str| {
            seen.borrow_mut().push(s.to_owned());
            s.starts_with("C:")
        };
        let plan = plan_key_files(&p, &|_| false, &local);
        assert_eq!(
            plan.iter().map(|(_, g)| *g).collect::<Vec<_>>(),
            [
                KeyGate::Ask(KeyOrigin::TeamFile),
                // A local key of a team file opens as before.
                KeyGate::Open,
                // Entered by the user: never asked, never checked.
                KeyGate::Open,
                KeyGate::Ask(KeyOrigin::Import),
            ]
        );
        assert_eq!(
            *seen.borrow(),
            [net, r"C:\Keys\team", "//srv/share/imported"],
            "only foreign key files are checked"
        );
    }

    #[test]
    fn approved_key_files_open_without_a_question() {
        let net = r"\\srv\share\k";
        let p = params(&[net], &[(net, KeyOrigin::Import)]);
        let approved = |q: &Path| q == Path::new(net);
        assert_eq!(
            plan_key_files(&p, &approved, &|_| false)[0].1,
            KeyGate::Open
        );
        let other = params(
            &[r"\\srv\share\k2"],
            &[(r"\\srv\share\k2", KeyOrigin::Import)],
        );
        assert_eq!(
            plan_key_files(&other, &approved, &|_| false)[0].1,
            KeyGate::Ask(KeyOrigin::Import),
            "a changed path asks again"
        );
    }

    #[test]
    fn default_keys_are_never_asked_for() {
        let mut p = params(&[], &[]);
        p.default_identity_dir = Some(PathBuf::from(r"\\home-srv\u\.ssh"));
        assert!(
            plan_key_files(&p, &|_| false, &|_| false)
                .iter()
                .all(|(_, g)| *g == KeyGate::Open)
        );
    }
}

#[cfg(test)]
mod key_file_tests {
    use super::*;
    use russh::keys::Algorithm;

    const PASSPHRASE: &str = "tangram-test-passphrase";

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    /// Since russh 0.66 decrypting key files is a crate feature (`key-encryption`): encrypted
    /// OpenSSH and PKCS#8 keys must still load and decrypt.
    #[test]
    fn encrypted_key_files_decrypt() {
        let dir = tangram_testutil::TestDir::new("ssh-keyfile");
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();

        let enc = key.encrypt(&mut rand::rng(), PASSPHRASE).unwrap();
        let text = enc.to_openssh(Default::default()).unwrap();
        let f = load_key_file(&write(dir.path(), "openssh", &text))
            .unwrap()
            .unwrap();
        assert!(matches!(f.material, Material::EncryptedOpenSsh(_)));
        assert_eq!(f.public.as_ref(), Some(key.public_key()));
        assert!(decrypt(&f.material, "wrong").is_none());
        assert_eq!(
            decrypt(&f.material, PASSPHRASE).map(|k| k.public_key().clone()),
            Some(key.public_key().clone())
        );

        let mut pem = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&key, PASSPHRASE.as_bytes(), 100, &mut pem)
            .unwrap();
        let f = load_key_file(&write(
            dir.path(),
            "pkcs8",
            &String::from_utf8(pem).unwrap(),
        ))
        .unwrap()
        .unwrap();
        assert!(matches!(f.material, Material::EncryptedPkcs8(_)));
        assert!(decrypt(&f.material, "wrong").is_none());
        assert_eq!(
            decrypt(&f.material, PASSPHRASE).map(|k| k.public_key().clone()),
            Some(key.public_key().clone())
        );
    }

    fn pkcs8_encrypted(key: &PrivateKey, passphrase: &str) -> String {
        let mut pem = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(key, passphrase.as_bytes(), 100, &mut pem).unwrap();
        String::from_utf8(pem).unwrap()
    }

    /// Encrypted PKCS#8 files are recognised without the passphrase (with the public key from
    /// `<file>.pub`), probed before asking, and decrypted off the runtime.
    #[test]
    fn encrypted_pkcs8_is_recognised_and_probed() {
        let dir = tangram_testutil::TestDir::new("ssh-keyfile-pkcs8");
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        for alg in [
            Algorithm::Ed25519,
            Algorithm::Ecdsa {
                curve: russh::keys::EcdsaCurve::NistP256,
            },
        ] {
            let key = PrivateKey::random(&mut rand::rng(), alg).unwrap();
            let path = write(dir.path(), "id_pkcs8", &pkcs8_encrypted(&key, PASSPHRASE));
            let f = load_key_file(&path).unwrap().unwrap();
            assert!(matches!(f.material, Material::EncryptedPkcs8(_)));
            assert_eq!(f.public, None, "no .pub yet");
            write(
                dir.path(),
                "id_pkcs8.pub",
                &key.public_key().to_openssh().unwrap(),
            );
            let f = load_key_file(&path).unwrap().unwrap();
            assert_eq!(f.public.as_ref(), Some(key.public_key()));
            assert!(matches!(
                rt.block_on(probe_async(&f.material)),
                Probe::NeedsPassphrase
            ));
            assert!(rt.block_on(decrypt_async(&f.material, "wrong")).is_none());
            let k = rt.block_on(decrypt_async(&f.material, PASSPHRASE)).unwrap();
            assert_eq!(k.key_data(), key.key_data());
            std::fs::remove_file(dir.path().join("id_pkcs8.pub")).unwrap();
        }

        // An empty passphrase is tried without asking (as OpenSSH does).
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let f = load_key_file(&write(dir.path(), "empty", &pkcs8_encrypted(&key, "")))
            .unwrap()
            .unwrap();
        let Probe::Key(k) = rt.block_on(probe_async(&f.material)) else {
            panic!("empty passphrase not tried");
        };
        assert_eq!(k.key_data(), key.key_data());

        // A scheme the library cannot decrypt (PBKDF2 with HMAC-SHA1, as written by older
        // OpenSSL) is reported, not asked for. Made by changing the PRF of a supported file:
        // hmacWithSHA256 (1.2.840.113549.2.9) to hmacWithSHA1 (….2.7), same length.
        let text = pkcs8_encrypted(&key, PASSPHRASE);
        let body: String = text.lines().filter(|l| !l.starts_with("-----")).collect();
        let mut der = data_encoding::BASE64.decode(body.as_bytes()).unwrap();
        let prf = [0x06, 0x08, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x02, 0x09];
        let at = der.windows(prf.len()).position(|w| w == prf).unwrap();
        der[at + prf.len() - 1] = 0x07;
        let sha1 = format!(
            "-----BEGIN ENCRYPTED PRIVATE KEY-----\n{}\n-----END ENCRYPTED PRIVATE KEY-----\n",
            data_encoding::BASE64.encode(&der)
        );
        let f = load_key_file(&write(dir.path(), "sha1", &sha1))
            .unwrap()
            .unwrap();
        let Probe::Unsupported(e) = rt.block_on(probe_async(&f.material)) else {
            panic!("unsupported scheme not recognised");
        };
        assert!(e.contains("1.2.840.113549.2.7"), "{e}");
    }

    /// Legacy PEM encryption russh cannot decrypt (anything but RSA with AES-128-CBC) is
    /// reported when the file is read; RSA with AES-128-CBC is asked for.
    #[test]
    fn legacy_pem_encryption() {
        let dir = tangram_testutil::TestDir::new("ssh-keyfile-pem");
        let pem = |label: &str, cipher: &str| {
            format!(
                "-----BEGIN {label} PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: {cipher},00112233445566778899AABBCCDDEEFF\n\nAAAA\n-----END {label} PRIVATE KEY-----\n"
            )
        };
        let r = load_key_file(&write(dir.path(), "ec", &pem("EC", "AES-128-CBC"))).unwrap();
        assert_eq!(
            r.err(),
            Some(KeyFileProblem::PemEncryption {
                kind: "EC".into(),
                cipher: "AES-128-CBC".into()
            })
        );
        let r = load_key_file(&write(dir.path(), "rsa3", &pem("RSA", "DES-EDE3-CBC"))).unwrap();
        assert_eq!(
            r.err(),
            Some(KeyFileProblem::PemEncryption {
                kind: "RSA".into(),
                cipher: "DES-EDE3-CBC".into()
            })
        );
        let f = load_key_file(&write(dir.path(), "rsa", &pem("RSA", "AES-128-CBC")))
            .unwrap()
            .unwrap();
        assert!(matches!(f.material, Material::EncryptedPem(_)));
    }

    /// Unusable key files are named in the error message; they do not count as "no key".
    #[test]
    fn unusable_key_files_in_issues() {
        let params = HostParams::new("h");
        let mut notes = Notes::default();
        notes
            .unusable
            .push(("k".into(), KeyFileProblem::PassphraseWrong));
        assert_eq!(
            notes.issues(&params),
            vec![AuthIssue::KeyFile {
                file: "k".into(),
                problem: KeyFileProblem::PassphraseWrong
            }]
        );
        notes.keys_offered = 1;
        assert_eq!(
            notes.issues(&params)[0],
            AuthIssue::NoMatchingKey { tried: 1 }
        );
        notes.keys_offered = 0;
        notes.agent_problem = Some(AgentProblem::NotResponding);
        assert!(matches!(notes.issues(&params)[0], AuthIssue::NoKey { .. }));
        assert_eq!(
            Notes::default().issues(&params)[0],
            AuthIssue::NoKey { agent: None }
        );
    }

    /// PuTTY key files are recognised by content (any name), unencrypted ones are used at once,
    /// encrypted ones carry their public key (the server is asked before the passphrase), and a
    /// damaged one is reported instead of skipped.
    #[test]
    fn ppk_key_files_load() {
        use crate::ppk::writer::{Options, to_ppk};
        let dir = tangram_testutil::TestDir::new("ssh-keyfile-ppk");
        let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();

        let plain = to_ppk(&key, &Options::v(3));
        let f = load_key_file(&write(dir.path(), "id_putty", &plain))
            .unwrap()
            .unwrap();
        assert!(matches!(&f.material, Material::Plain(k) if k.key_data() == key.key_data()));

        let enc = to_ppk(
            &key,
            &Options {
                passphrase: Some(PASSPHRASE),
                ..Options::v(2)
            },
        );
        let f = load_key_file(&write(dir.path(), "key.ppk", &enc))
            .unwrap()
            .unwrap();
        assert!(matches!(f.material, Material::EncryptedPpk(_)));
        assert_eq!(f.public.as_ref(), Some(key.public_key()));
        assert!(decrypt(&f.material, "wrong").is_none());
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let k = rt.block_on(decrypt_async(&f.material, PASSPHRASE)).unwrap();
        assert_eq!(k.key_data(), key.key_data());
        assert!(rt.block_on(decrypt_async(&f.material, "wrong")).is_none());

        let damaged = plain.replace("Private-MAC: ", "Private-MAC: 00");
        let r = load_key_file(&write(dir.path(), "damaged.ppk", &damaged)).unwrap();
        assert_eq!(r.err(), Some(KeyFileProblem::PpkDamaged));
        // Missing files stay quiet.
        assert!(load_key_file(&dir.path().join("missing.ppk")).is_none());
    }
}
