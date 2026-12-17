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
use crate::manager::Prompter;
use crate::params::{AuthMethod, HostParams};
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
                issues.push(AuthIssue::NoKey {
                    agent: self.agent_problem.clone(),
                });
            } else {
                issues.push(AuthIssue::NoMatchingKey {
                    tried: self.keys_offered,
                });
            }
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
    EncryptedOther(String),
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
    load_other_key_file(path, text).map(Ok)
}

fn load_other_key_file(path: &Path, text: String) -> Option<KeyFile> {
    if text.contains("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let key = PrivateKey::from_openssh(text.trim()).ok()?;
        let public = Some(key.public_key().clone());
        let material = if key.is_encrypted() {
            Material::EncryptedOpenSsh(key)
        } else {
            Material::Plain(key)
        };
        return Some(KeyFile {
            path: path.to_owned(),
            public,
            material,
        });
    }
    match russh::keys::decode_secret_key(&text, None) {
        Ok(key) => Some(KeyFile {
            path: path.to_owned(),
            public: Some(key.public_key().clone()),
            material: Material::Plain(key),
        }),
        Err(russh::keys::Error::KeyIsEncrypted) => {
            let mut pub_path = path.as_os_str().to_owned();
            pub_path.push(".pub");
            Some(KeyFile {
                path: path.to_owned(),
                public: russh::keys::load_public_key(PathBuf::from(pub_path)).ok(),
                material: Material::EncryptedOther(text),
            })
        }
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
    let files: Vec<KeyFile> = ctx
        .params
        .effective_identity_files()
        .iter()
        .filter_map(|p| match load_key_file(p)? {
            Ok(f) => Some(f),
            Err(problem) => {
                ctx.prompter.warn(SshWarning::KeyFileUnusable {
                    file: p.clone(),
                    problem,
                });
                None
            }
        })
        .collect();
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
        notes.keys_offered += 1;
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
            | Material::EncryptedOther(_)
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
                    Ok(Some(k)) => k,
                    Ok(None) => continue,
                    Err(e) => {
                        soft(e, notes)?;
                        continue;
                    }
                }
            }
        };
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

fn decrypt(material: &Material, passphrase: &str) -> Option<PrivateKey> {
    match material {
        Material::EncryptedOpenSsh(k) => k.decrypt(passphrase).ok(),
        Material::EncryptedOther(text) => {
            russh::keys::decode_secret_key(text, Some(passphrase)).ok()
        }
        Material::EncryptedPpk(f) => f.decode(Some(passphrase)),
        Material::Plain(k) => Some(k.clone()),
    }
}

/// [`decrypt`], with the key derivation of PuTTY files (Argon2, bounded by `ppk`) on a blocking
/// thread so the connections on the runtime are not held up.
async fn decrypt_async(material: &Material, passphrase: &str) -> Option<PrivateKey> {
    let Material::EncryptedPpk(f) = material else {
        return decrypt(material, passphrase);
    };
    let f = Arc::clone(f);
    let passphrase = zeroize::Zeroizing::new(passphrase.to_owned());
    tokio::task::spawn_blocking(move || f.decode(Some(passphrase.as_str())))
        .await
        .ok()
        .flatten()
}

/// Decrypts a key file: with the stored passphrases first (named secret, remembered entry),
/// then by asking (up to `number_of_password_prompts` times). `Ok(None)`: gave up after too
/// many wrong passphrases.
async fn decrypt_with_prompt(
    path: &Path,
    material: &Material,
    ctx: &AuthCtx<'_>,
) -> Result<Option<PrivateKey>, DisconnectReason> {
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
                return Ok(Some(k));
            }
            slot.refused(c.source);
            continue;
        }
        if asked >= attempts {
            return Ok(None);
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
            return Ok(Some(k));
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
    for _ in 0..attempts {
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
        // Only the decryption is checked here: `load_key_file` does not recognise an encrypted
        // PKCS#8 file yet (russh reports a format error, not `KeyIsEncrypted`, without a
        // passphrase; same in 0.65).
        let material = Material::EncryptedOther(String::from_utf8(pem).unwrap());
        assert!(decrypt(&material, "wrong").is_none());
        assert_eq!(
            decrypt(&material, PASSPHRASE).map(|k| k.public_key().clone()),
            Some(key.public_key().clone())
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
