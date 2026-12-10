//! IMAP connections through `async-imap`, with the socket and TLS owned by
//! this crate: the TCP connection goes to the policy-validated address and
//! the handshake is done by `offtray-tls` against the configured name.
//!
//! [`ImapSession`] exposes only the commands the adapter needs. It has no
//! method that issues a plain `EXPUNGE` or `CLOSE`, and raw commands are
//! checked against that rule, so nothing can remove unrelated messages.

use std::collections::HashSet;
use std::sync::Arc;

use async_imap::types::UnsolicitedResponse;
use imap_proto::rfc4315::UidSetMember;
use imap_proto::{AttributeValue, NameAttribute, RequestId, Response, ResponseCode, Status};
use offtray_contracts::ErrorCategory;
use offtray_contracts::capabilities::{TlsInfo, TransportSecurity};
use offtray_contracts::provider::{CancellationToken, ProviderError, ProviderMessage};
use offtray_tls::{ClientTls, ClientTlsStream};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpStream;
use tokio::sync::OnceCell;

use crate::config::Timeouts;
use crate::endpoint::{EndpointRole, Resolver, ValidatedEndpoint, resolve_endpoint};
use crate::errors::{
    OpError, connect_error, imap_error, imap_status, io_error, safe_message, tls_error,
};
use offtray_contracts::capabilities::ServerEndpoint;

pub type ImapStream = ClientTlsStream<TcpStream>;
type Session = async_imap::Session<ImapStream>;

/// Where a connection attempt failed (for the step-by-step connection test).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Resolve,
    Connect,
    Auth,
}

#[derive(Debug)]
pub struct ConnectFailure {
    pub stage: Stage,
    pub error: ProviderError,
    /// Negotiated TLS when the failure happened after the handshake.
    pub tls: Option<TlsInfo>,
}

impl ConnectFailure {
    fn at(stage: Stage, error: ProviderError) -> Self {
        Self {
            stage,
            error,
            tls: None,
        }
    }
}

/// Everything needed to open authenticated connections for one account.
pub struct Connector {
    pub imap: ServerEndpoint,
    pub smtp: ServerEndpoint,
    pub allow_private_network: bool,
    pub extra_ca_pem: Option<String>,
    /// IMAP login name (and SMTP's when `smtp_username` is `None`).
    pub username: String,
    /// SMTP login name when it differs from the IMAP one.
    pub smtp_username: Option<String>,
    pub password: String,
    pub resolver: Arc<dyn Resolver>,
    pub timeouts: Timeouts,
    tls: OnceCell<ClientTls>,
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connector").finish_non_exhaustive()
    }
}

impl Connector {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        imap: ServerEndpoint,
        smtp: ServerEndpoint,
        allow_private_network: bool,
        extra_ca_pem: Option<String>,
        username: String,
        smtp_username: Option<String>,
        password: String,
        resolver: Arc<dyn Resolver>,
        timeouts: Timeouts,
    ) -> Self {
        Self {
            imap,
            smtp,
            allow_private_network,
            extra_ca_pem,
            username,
            smtp_username,
            password,
            resolver,
            timeouts,
            tls: OnceCell::new(),
        }
    }

    /// The login name used for SMTP.
    pub fn smtp_login(&self) -> &str {
        self.smtp_username.as_deref().unwrap_or(&self.username)
    }

    /// The TLS policy client, built once (loading the system roots off the
    /// async threads).
    pub async fn client_tls(&self) -> Result<&ClientTls, ProviderError> {
        self.tls
            .get_or_try_init(|| async {
                let pem = self.extra_ca_pem.clone();
                tokio::task::spawn_blocking(move || ClientTls::new(pem.as_deref()))
                    .await
                    .map_err(|_| {
                        ProviderError::transient("The TLS configuration could not be loaded.")
                    })?
                    .map_err(|e| tls_error(&e))
            })
            .await
    }

    pub async fn resolve(&self, role: EndpointRole) -> Result<ValidatedEndpoint, ProviderError> {
        let endpoint = match role {
            EndpointRole::Imap => &self.imap,
            EndpointRole::Smtp => &self.smtp,
        };
        resolve_endpoint(
            endpoint,
            role,
            self.allow_private_network,
            self.resolver.as_ref(),
        )
        .await
    }

    /// Resolves, connects, secures and authenticates one IMAP connection.
    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn open_imap(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ImapSession, ConnectFailure> {
        let endpoint = self
            .resolve(EndpointRole::Imap)
            .await
            .map_err(|e| ConnectFailure::at(Stage::Resolve, e))?;
        self.open_imap_at(&endpoint, cancel).await
    }

    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn open_imap_at(
        &self,
        endpoint: &ValidatedEndpoint,
        cancel: &CancellationToken,
    ) -> Result<ImapSession, ConnectFailure> {
        self.open_imap_as(endpoint, &self.username, cancel).await
    }

    /// Like `open_imap_at`, signing in as `username` instead of the
    /// configured name (the one documented fallback of account setup).
    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn open_imap_as(
        &self,
        endpoint: &ValidatedEndpoint,
        username: &str,
        cancel: &CancellationToken,
    ) -> Result<ImapSession, ConnectFailure> {
        let work = self.open_inner(endpoint, username);
        tokio::select! {
            () = cancel.cancelled() => Err(ConnectFailure::at(Stage::Connect, ProviderError::cancelled())),
            r = tokio::time::timeout(self.timeouts.connect, work) => match r {
                Ok(r) => r,
                Err(_) => Err(ConnectFailure::at(
                    Stage::Connect,
                    ProviderError::transient("The mail server did not respond in time.")
                        .with_diagnostic("timeout:connect"),
                )),
            },
        }
    }

    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    async fn open_inner(
        &self,
        endpoint: &ValidatedEndpoint,
        username: &str,
    ) -> Result<ImapSession, ConnectFailure> {
        let connect_fail = |e: ProviderError| ConnectFailure::at(Stage::Connect, e);
        let tls = self.client_tls().await.map_err(connect_fail)?;
        let server_name = offtray_tls::server_name(&endpoint.tls_name())
            .map_err(|e| connect_fail(tls_error(&e)))?;
        let tcp = TcpStream::connect(endpoint.addr)
            .await
            .map_err(|e| connect_fail(connect_error(&e)))?;
        let _ = tcp.set_nodelay(true);
        let stream = match endpoint.security {
            TransportSecurity::Tls => tls
                .connect(server_name, tcp)
                .await
                .map_err(|e| connect_fail(tls_error(&e)))?,
            TransportSecurity::Starttls => {
                let mut client = async_imap::Client::new(tcp);
                read_greeting(&mut client, true)
                    .await
                    .map_err(connect_fail)?;
                // Mandatory STARTTLS: a server that refuses it is a TLS failure.
                client
                    .run_command_and_check_ok("STARTTLS", None)
                    .await
                    .map_err(|e| match imap_error(e) {
                        OpError::Provider(_) => connect_fail(
                            ProviderError::new(
                                ErrorCategory::Tls,
                                safe_message(ErrorCategory::Tls),
                            )
                            .with_diagnostic("tls:starttls-refused"),
                        ),
                        other => connect_fail(other.into_provider()),
                    })?;
                // `into_inner` discards anything buffered after the STARTTLS
                // reply (response injection) before the handshake.
                tls.connect(server_name, client.into_inner())
                    .await
                    .map_err(|e| connect_fail(tls_error(&e)))?
            }
        };
        let info = offtray_tls::describe(stream.get_ref().1);
        let mut client = async_imap::Client::new(stream);
        if endpoint.security == TransportSecurity::Tls {
            read_greeting(&mut client, false)
                .await
                .map_err(connect_fail)?;
        }
        let with_tls = |stage: Stage, error: ProviderError| ConnectFailure {
            stage,
            error,
            tls: info.clone(),
        };
        let pre_auth = capability_list(&mut client)
            .await
            .map_err(|e| with_tls(Stage::Connect, e.into_provider()))?;
        let plain = pre_auth.contains("AUTH=PLAIN");
        let session = if plain {
            let auth = PlainAuth {
                username: username.to_owned(),
                password: self.password.clone(),
            };
            client.authenticate("PLAIN", auth).await
        } else if pre_auth.contains("LOGINDISABLED") {
            return Err(with_tls(
                Stage::Auth,
                ProviderError::unsupported("The server offers no supported sign-in method.")
                    .with_diagnostic("imap:no-auth-mechanism"),
            ));
        } else {
            client.login(username, &self.password).await
        };
        let session = session.map_err(|(e, _)| {
            let mut error = imap_error(e).into_provider();
            // Any definite refusal of LOGIN/AUTHENTICATE is a credential problem.
            if error.category == ErrorCategory::Transient
                && error
                    .diagnostic
                    .as_deref()
                    .is_some_and(|d| d == "imap:NO" || d == "imap:BAD")
            {
                error = ProviderError::auth(safe_message(ErrorCategory::Auth))
                    .with_diagnostic(error.diagnostic.unwrap_or_default());
            }
            with_tls(Stage::Auth, error)
        })?;
        let mut s = ImapSession::from_inner(session, ServerCaps::default(), info.clone());
        let caps = s
            .capabilities()
            .await
            .map_err(|e| with_tls(Stage::Auth, e.into_provider()))?;
        let server = ServerCaps::from_names(&caps);
        s.caps = server;
        if server.condstore && server.enable {
            // Makes HIGHESTMODSEQ and MODSEQ reliably available.
            s.command("ENABLE CONDSTORE", |_| {})
                .await
                .map_err(|e| with_tls(Stage::Auth, e.into_provider()))?;
        }
        s.drain();
        Ok(s)
    }
}

/// SASL PLAIN response (authorization identity empty).
struct PlainAuth {
    username: String,
    password: String,
}

impl async_imap::Authenticator for PlainAuth {
    type Response = Vec<u8>;
    fn process(&mut self, _challenge: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.username.len() + self.password.len() + 2);
        out.push(0);
        out.extend_from_slice(self.username.as_bytes());
        out.push(0);
        out.extend_from_slice(self.password.as_bytes());
        out
    }
}

async fn read_greeting<T>(
    client: &mut async_imap::Client<T>,
    plaintext: bool,
) -> Result<(), ProviderError>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let greeting = client
        .read_response()
        .await
        .map_err(|e| io_error(&e).into_provider())?
        .ok_or_else(|| OpError::Lost("closed").into_provider())?;
    match greeting.parsed() {
        Response::Data {
            status: Status::Ok, ..
        } => Ok(()),
        // A pre-authenticated plaintext session can never be upgraded.
        Response::Data {
            status: Status::PreAuth,
            ..
        } if plaintext => Err(ProviderError::new(
            ErrorCategory::Tls,
            safe_message(ErrorCategory::Tls),
        )
        .with_diagnostic("tls:preauth-plaintext")),
        Response::Data {
            status: Status::PreAuth,
            ..
        } => Err(
            ProviderError::unsupported("Pre-authenticated sessions are not supported.")
                .with_diagnostic("imap:preauth"),
        ),
        Response::Data {
            status: Status::Bye,
            ..
        } => Err(
            ProviderError::transient(safe_message(ErrorCategory::Transient))
                .with_diagnostic("imap:greeting-bye"),
        ),
        _ => Err(
            ProviderError::transient(safe_message(ErrorCategory::Transient))
                .with_diagnostic("imap:greeting"),
        ),
    }
}

/// `CAPABILITY` before authentication (over TLS), as upper-case names.
async fn capability_list<T>(client: &mut async_imap::Client<T>) -> Result<HashSet<String>, OpError>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + std::fmt::Debug + Send,
{
    let (tx, rx) = async_channel::bounded::<UnsolicitedResponse>(16);
    client
        .run_command_and_check_ok("CAPABILITY", Some(tx))
        .await
        .map_err(imap_error)?;
    let mut caps = HashSet::new();
    while let Ok(item) = rx.try_recv() {
        if let UnsolicitedResponse::Other(data) = item
            && let Response::Capabilities(list) = data.parsed()
        {
            caps.extend(list.iter().map(cap_name));
        }
    }
    Ok(caps)
}

/// Server extensions the adapter uses.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ServerCaps {
    pub r#move: bool,
    pub uidplus: bool,
    pub condstore: bool,
    pub idle: bool,
    pub special_use: bool,
    pub enable: bool,
}

impl ServerCaps {
    fn from_names(caps: &HashSet<String>) -> Self {
        Self {
            r#move: caps.contains("MOVE"),
            uidplus: caps.contains("UIDPLUS"),
            condstore: caps.contains("CONDSTORE") || caps.contains("QRESYNC"),
            idle: caps.contains("IDLE"),
            special_use: caps.contains("SPECIAL-USE") || caps.contains("XLIST"),
            enable: caps.contains("ENABLE"),
        }
    }
}

/// Status of a selected or examined mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxStatus {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub exists: u32,
    pub highest_modseq: Option<u64>,
}

/// One LIST entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListEntry {
    /// Wire name (modified UTF-7).
    pub name: String,
    pub delimiter: Option<String>,
    pub no_select: bool,
    pub special_use: Option<&'static str>,
}

/// `COPYUID` / `MOVE` mapping: destination UIDVALIDITY and source -> destination UIDs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CopyUid {
    pub uid_validity: u32,
    pub map: Vec<(u32, u32)>,
}

#[derive(Debug, Default)]
struct RawOutcome {
    copy_uid: Option<CopyUid>,
    append_uid: Option<(u32, u32)>,
}

fn expand(set: &[UidSetMember]) -> Vec<u32> {
    let mut out = Vec::new();
    for member in set {
        match member {
            UidSetMember::Uid(u) => out.push(*u),
            UidSetMember::UidRange(r) => {
                // Bound the expansion: a hostile server cannot make us allocate without limit.
                let (lo, hi) = (*r.start().min(r.end()), *r.end().max(r.start()));
                out.extend((lo..=hi).take(100_000));
            }
        }
        if out.len() >= 100_000 {
            break;
        }
    }
    out
}

/// Quotes an IMAP string argument (RFC 3501 `quoted`).
pub fn quote(text: &str) -> Result<String, OpError> {
    if text.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(OpError::Provider(
            ProviderError::permanent("A name contains characters that cannot be sent.")
                .with_diagnostic("imap:quote"),
        ));
    }
    Ok(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

const METADATA_QUERY: &str = "(UID FLAGS INTERNALDATE RFC822.SIZE ENVELOPE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (REFERENCES IN-REPLY-TO LIST-ID LIST-UNSUBSCRIBE LIST-POST PRECEDENCE AUTO-SUBMITTED)])";

/// An authenticated IMAP connection.
///
/// Every command is read to its tagged completion here: `async-imap`'s
/// streaming helpers (SEARCH, FETCH, LIST, STORE, EXPUNGE) end at the tagged
/// response without checking its status, and treat a closed connection as
/// the end of the results, which would turn a refusal or a dropped
/// connection into a silently empty or truncated answer.
pub struct ImapSession {
    inner: Session,
    pub caps: ServerCaps,
    pub tls: Option<TlsInfo>,
    selected: Option<Selected>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Selected {
    path: String,
    read_only: bool,
    uid_validity: u32,
}

/// The folder's UIDVALIDITY changed while it was being worked on.
pub fn uid_validity_changed() -> OpError {
    OpError::Provider(
        ProviderError::conflict("The folder was reset on the server.")
            .with_diagnostic("uidvalidity:changed"),
    )
}

pub fn is_uid_validity_changed(e: &ProviderError) -> bool {
    e.diagnostic.as_deref() == Some("uidvalidity:changed")
}

impl std::fmt::Debug for ImapSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapSession")
            .field("caps", &self.caps)
            .finish_non_exhaustive()
    }
}

fn flags_from(list: &[std::borrow::Cow<'_, str>]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

impl ImapSession {
    /// Discards queued unsolicited responses (bounded by the library anyway).
    pub fn drain(&mut self) {
        while self.inner.unsolicited_responses.try_recv().is_ok() {}
    }

    pub fn from_inner(inner: Session, caps: ServerCaps, tls: Option<TlsInfo>) -> Self {
        Self {
            inner,
            caps,
            tls,
            selected: None,
        }
    }

    /// Runs one tagged command, passes every untagged response to `on`, and
    /// checks the tagged status. A closed connection is `Lost`.
    async fn command(
        &mut self,
        command: &str,
        mut on: impl FnMut(&Response<'_>) + Send,
    ) -> Result<RawOutcome, OpError> {
        let verb = command
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_uppercase();
        if verb == "EXPUNGE" || verb == "CLOSE" {
            return Err(OpError::Provider(
                ProviderError::unsupported("Refusing a command that could remove unrelated mail.")
                    .with_diagnostic("imap:guard"),
            ));
        }
        let id = self.inner.run_command(command).await.map_err(imap_error)?;
        self.finish(&id, &mut on).await
    }

    async fn finish(
        &mut self,
        id: &RequestId,
        on: &mut (impl FnMut(&Response<'_>) + Send),
    ) -> Result<RawOutcome, OpError> {
        let mut outcome = RawOutcome::default();
        loop {
            let resp = self
                .inner
                .read_response()
                .await
                .map_err(|e| io_error(&e))?
                .ok_or(OpError::Lost("closed"))?;
            let parsed = resp.parsed();
            match parsed {
                Response::Done {
                    tag,
                    status,
                    outcome: o,
                } if tag == id => {
                    capture(&mut outcome, o.code.as_ref());
                    return match status {
                        Status::Ok => Ok(outcome),
                        _ => Err(done_error(status, parsed)),
                    };
                }
                Response::Data {
                    status: Status::Ok,
                    outcome: o,
                } => {
                    capture(&mut outcome, o.code.as_ref());
                    on(parsed);
                }
                other => on(other),
            }
        }
    }

    async fn open_mailbox(&mut self, verb: &str, path: &str) -> Result<MailboxStatus, OpError> {
        self.selected = None;
        let mut exists = 0u32;
        let mut uid_validity = None;
        let mut uid_next = None;
        let mut highest_modseq = None;
        let cmd = format!("{verb} {}", quote(path)?);
        self.command(&cmd, |r| match r {
            Response::MailboxData(imap_proto::MailboxDatum::Exists(n)) => exists = *n,
            Response::Data { outcome, .. } => match outcome.code {
                Some(ResponseCode::UidValidity(v)) => uid_validity = Some(v),
                Some(ResponseCode::UidNext(v)) => uid_next = Some(v),
                Some(ResponseCode::HighestModSeq(v)) => highest_modseq = Some(v),
                _ => {}
            },
            _ => {}
        })
        .await?;
        let uid_validity = uid_validity.ok_or_else(|| {
            OpError::Provider(
                ProviderError::permanent("The server did not report UIDVALIDITY.")
                    .with_diagnostic("imap:no-uidvalidity"),
            )
        })?;
        let uid_next = match uid_next {
            Some(n) => n,
            None => self
                .uid_search("ALL")
                .await?
                .iter()
                .max()
                .map_or(1, |m| m.saturating_add(1)),
        };
        self.selected = Some(Selected {
            path: path.to_owned(),
            read_only: verb == "EXAMINE",
            uid_validity,
        });
        Ok(MailboxStatus {
            uid_validity,
            uid_next,
            exists,
            highest_modseq,
        })
    }

    /// EXAMINE (read-only: nothing on this selection can set `\Seen`).
    pub async fn examine(&mut self, path: &str) -> Result<MailboxStatus, OpError> {
        self.open_mailbox("EXAMINE", path).await
    }

    /// SELECT (read-write, for mutations).
    pub async fn select(&mut self, path: &str) -> Result<MailboxStatus, OpError> {
        self.open_mailbox("SELECT", path).await
    }

    /// EXAMINEs `path` unless it is already examined with this UIDVALIDITY.
    pub async fn ensure_examined(&mut self, path: &str, uid_validity: u32) -> Result<(), OpError> {
        if self
            .selected
            .as_ref()
            .is_some_and(|s| s.path == path && s.read_only && s.uid_validity == uid_validity)
        {
            return Ok(());
        }
        if self.examine(path).await?.uid_validity != uid_validity {
            return Err(uid_validity_changed());
        }
        Ok(())
    }

    /// `CAPABILITY` (after authentication) as upper-case names.
    pub async fn capabilities(&mut self) -> Result<HashSet<String>, OpError> {
        let mut caps = HashSet::new();
        self.command("CAPABILITY", |r| {
            if let Response::Capabilities(list) = r {
                caps.extend(list.iter().map(cap_name));
            }
        })
        .await?;
        Ok(caps)
    }

    pub async fn list(&mut self) -> Result<Vec<ListEntry>, OpError> {
        let mut entries = Vec::new();
        self.command("LIST \"\" \"*\"", |r| {
            if let Response::MailboxData(imap_proto::MailboxDatum::List(data)) = r {
                let mut no_select = false;
                let mut special_use = None;
                for attr in &data.name_attributes {
                    match attr {
                        NameAttribute::NoSelect => no_select = true,
                        NameAttribute::All => special_use = special_use.or(Some("\\All")),
                        NameAttribute::Archive => special_use = special_use.or(Some("\\Archive")),
                        NameAttribute::Drafts => special_use = special_use.or(Some("\\Drafts")),
                        NameAttribute::Flagged => special_use = special_use.or(Some("\\Flagged")),
                        NameAttribute::Junk => special_use = special_use.or(Some("\\Junk")),
                        NameAttribute::Sent => special_use = special_use.or(Some("\\Sent")),
                        NameAttribute::Trash => special_use = special_use.or(Some("\\Trash")),
                        NameAttribute::Extension(e) => {
                            if e.eq_ignore_ascii_case("\\NonExistent") {
                                no_select = true;
                            } else if e.eq_ignore_ascii_case("\\Important") {
                                special_use = special_use.or(Some("\\Important"));
                            }
                        }
                        _ => {}
                    }
                }
                if entries.len() < 100_000 {
                    entries.push(ListEntry {
                        name: data.name.to_string(),
                        delimiter: data.delimiter.as_ref().map(ToString::to_string),
                        no_select,
                        special_use,
                    });
                }
            }
        })
        .await?;
        Ok(entries)
    }

    pub async fn uid_search(&mut self, query: &str) -> Result<Vec<u32>, OpError> {
        let mut found = Vec::new();
        self.command(&format!("UID SEARCH {query}"), |r| {
            if let Response::MailboxData(imap_proto::MailboxDatum::Search(ids)) = r {
                found.extend_from_slice(ids);
            }
        })
        .await?;
        found.sort_unstable();
        found.dedup();
        Ok(found)
    }

    /// Metadata only: no body, `BODY.PEEK` for the threading headers.
    /// Returns `(uid, message)` for complete metadata responses.
    pub async fn fetch_metadata(
        &mut self,
        set: &str,
        path: &str,
        mailbox_key: &str,
        uid_validity: u32,
    ) -> Result<Vec<(u32, ProviderMessage)>, OpError> {
        if set.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        self.command(&format!("UID FETCH {set} {METADATA_QUERY}"), |r| {
            if let Response::Fetch(_, attrs) = r
                && let Some(m) =
                    crate::message::from_attributes(path, mailbox_key, uid_validity, attrs)
            {
                out.push(m);
            }
        })
        .await?;
        Ok(out)
    }

    /// UID and flags, optionally only those changed since `modseq` (CONDSTORE).
    pub async fn fetch_flags(
        &mut self,
        set: &str,
        changed_since: Option<u64>,
    ) -> Result<Vec<(u32, Vec<String>)>, OpError> {
        if set.is_empty() {
            return Ok(Vec::new());
        }
        let cmd = match changed_since {
            Some(m) => format!("UID FETCH {set} (UID FLAGS) (CHANGEDSINCE {m})"),
            None => format!("UID FETCH {set} (UID FLAGS)"),
        };
        let mut out = Vec::new();
        self.command(&cmd, |r| {
            if let Response::Fetch(_, attrs) = r {
                let uid = attrs.iter().find_map(|a| match a {
                    AttributeValue::Uid(u) => Some(*u),
                    _ => None,
                });
                let flags = attrs.iter().find_map(|a| match a {
                    AttributeValue::Flags(f) => Some(flags_from(f)),
                    _ => None,
                });
                if let (Some(uid), Some(flags)) = (uid, flags) {
                    out.push((uid, flags));
                }
            }
        })
        .await?;
        Ok(out)
    }

    /// The complete message source via `BODY.PEEK[]` (never sets `\Seen`).
    pub async fn fetch_raw(&mut self, uid: u32) -> Result<Option<Vec<u8>>, OpError> {
        let mut raw = None;
        self.command(&format!("UID FETCH {uid} (UID BODY.PEEK[])"), |r| {
            if let Response::Fetch(_, attrs) = r
                && attrs
                    .iter()
                    .any(|a| matches!(a, AttributeValue::Uid(u) if *u == uid))
            {
                for a in attrs {
                    if let AttributeValue::BodySection {
                        section: None,
                        data: Some(data),
                        ..
                    } = a
                    {
                        raw = Some(data.to_vec());
                    }
                }
            }
        })
        .await?;
        Ok(raw)
    }

    /// `UID STORE <set> +FLAGS.SILENT` / `-FLAGS.SILENT`.
    pub async fn store(&mut self, set: &str, add: bool, flags: &[&str]) -> Result<(), OpError> {
        if set.is_empty() || flags.is_empty() {
            return Ok(());
        }
        let cmd = format!(
            "UID STORE {set} {}FLAGS.SILENT ({})",
            if add { "+" } else { "-" },
            flags.join(" ")
        );
        self.command(&cmd, |_| {}).await.map(|_| ())
    }

    /// `UID MOVE` (RFC 6851). Returns the COPYUID mapping when reported.
    pub async fn uid_move(&mut self, set: &str, dest: &str) -> Result<Option<CopyUid>, OpError> {
        let cmd = format!("UID MOVE {set} {}", quote(dest)?);
        Ok(self.command(&cmd, |_| {}).await?.copy_uid)
    }

    /// `UID COPY`. Returns the COPYUID mapping when reported.
    pub async fn uid_copy(&mut self, set: &str, dest: &str) -> Result<Option<CopyUid>, OpError> {
        let cmd = format!("UID COPY {set} {}", quote(dest)?);
        Ok(self.command(&cmd, |_| {}).await?.copy_uid)
    }

    /// `UID EXPUNGE <set>` (UIDPLUS): removes exactly these UIDs.
    pub async fn uid_expunge(&mut self, set: &str) -> Result<(), OpError> {
        if !self.caps.uidplus {
            return Err(OpError::Provider(
                ProviderError::unsupported("The server cannot remove a single message safely.")
                    .with_diagnostic("imap:no-uidplus"),
            ));
        }
        if set.is_empty() {
            return Ok(());
        }
        self.command(&format!("UID EXPUNGE {set}"), |_| {})
            .await
            .map(|_| ())
    }

    /// `APPEND` with a synchronizing literal. Returns APPENDUID when reported.
    pub async fn append(
        &mut self,
        dest: &str,
        flags: &[&str],
        content: &[u8],
    ) -> Result<Option<(u32, u32)>, OpError> {
        let cmd = format!(
            "APPEND {} ({}) {{{}}}",
            quote(dest)?,
            flags.join(" "),
            content.len()
        );
        let id = self.inner.run_command(&cmd).await.map_err(imap_error)?;
        loop {
            let resp = self
                .inner
                .read_response()
                .await
                .map_err(|e| io_error(&e))?
                .ok_or(OpError::Lost("closed"))?;
            match resp.parsed() {
                Response::Continue { .. } => break,
                Response::Done { tag, status, .. } if *tag == id => {
                    return Err(done_error(status, resp.parsed()));
                }
                _ => {}
            }
        }
        let stream = self.inner.get_mut();
        stream.write_all(content).await.map_err(|e| io_error(&e))?;
        stream.write_all(b"\r\n").await.map_err(|e| io_error(&e))?;
        stream.flush().await.map_err(|e| io_error(&e))?;
        Ok(self.finish(&id, &mut |_| {}).await?.append_uid)
    }

    pub async fn logout(mut self) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.inner.logout()).await;
    }

    pub fn idle(
        self,
    ) -> (
        async_imap::extensions::idle::Handle<ImapStream>,
        ServerCaps,
        Option<TlsInfo>,
    ) {
        (self.inner.idle(), self.caps, self.tls)
    }
}

fn cap_name(c: &imap_proto::Capability<'_>) -> String {
    match c {
        imap_proto::Capability::Imap4rev1 => "IMAP4REV1".to_owned(),
        imap_proto::Capability::Auth(m) => format!("AUTH={}", m.to_ascii_uppercase()),
        imap_proto::Capability::Atom(a) => a.to_ascii_uppercase(),
    }
}

fn capture(outcome: &mut RawOutcome, code: Option<&ResponseCode<'_>>) {
    match code {
        Some(ResponseCode::CopyUid(uv, src, dst)) => {
            let src = expand(src);
            let dst = expand(dst);
            if src.len() == dst.len() {
                outcome.copy_uid = Some(CopyUid {
                    uid_validity: *uv,
                    map: src.into_iter().zip(dst).collect(),
                });
            }
        }
        Some(ResponseCode::AppendUid(uv, uids)) => {
            if let [UidSetMember::Uid(uid)] = uids.as_slice() {
                outcome.append_uid = Some((*uv, *uid));
            }
        }
        _ => {}
    }
}

fn done_error(status: &Status, resp: &Response<'_>) -> OpError {
    let text = match resp {
        Response::Done { outcome, .. } | Response::Data { outcome, .. } => {
            format!("code: {:?}, info: {:?}", outcome.code, outcome.information)
        }
        _ => String::new(),
    };
    match status {
        Status::No => imap_status("NO", &text),
        Status::Bad => imap_status("BAD", &text),
        _ => OpError::Lost("bye"),
    }
}
