//! Authenticated SMTP submission through `async-smtp`, over a socket and TLS
//! session owned by this crate. One attempt per send, never retried.
//!
//! Outcome classification:
//! - anything that fails before the end-of-data marker is written (policy,
//!   TLS, auth, MAIL/RCPT/DATA refusals, connection loss) => `rejected`;
//! - a definite reply to the message data => `accepted` or `rejected`;
//! - connection loss or timeout after the end-of-data marker was handed to
//!   the socket => `unknown` (the server may have accepted it).

use std::fmt;
use std::time::Duration;

use async_smtp::authentication::{Credentials, Mechanism};
use async_smtp::commands::{DataCommand, MailCommand, QuitCommand, RcptCommand};
use async_smtp::error::Error as SmtpError;
use async_smtp::{EmailAddress, SmtpClient, SmtpTransport};
use offtray_contracts::ErrorCategory;
use offtray_contracts::capabilities::{TlsInfo, TransportSecurity};
use offtray_contracts::provider::{
    CancellationToken, OutcomeError, ProviderError, SendOutcome, SendRequest, SendStatus, SentCopy,
};
use offtray_tls::ClientTlsStream;
use tokio::io::BufReader;
use tokio::net::TcpStream;

use crate::adapter::{ImapSmtpAdapter, PRIMARY_IDENTITY_KEY};
use crate::endpoint::{EndpointRole, ValidatedEndpoint};
use crate::errors::{connect_error, safe_message, smtp_reply, tls_error};
use crate::imap::{ConnectFailure, Connector, Stage};

type Stream = BufReader<ClientTlsStream<TcpStream>>;

/// An open, TLS-protected SMTP session.
pub struct SmtpSession {
    transport: SmtpTransport<Stream>,
    pub tls: Option<TlsInfo>,
    command_timeout: Duration,
}

impl fmt::Debug for SmtpSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpSession").finish_non_exhaustive()
    }
}

fn reply_code(response: &async_smtp::response::Response) -> u16 {
    response.code.to_string().parse().unwrap_or(0)
}

/// Classifies an SMTP failure that happened before any message data was sent.
fn before_data(error: &SmtpError) -> ProviderError {
    match error {
        SmtpError::Transient(r) | SmtpError::Permanent(r) => smtp_reply(reply_code(r)),
        SmtpError::Timeout(_) => {
            ProviderError::transient("The mail server did not respond in time.")
                .with_diagnostic("timeout:smtp")
        }
        _ => ProviderError::transient(safe_message(ErrorCategory::Transient))
            .with_diagnostic("smtp:connection"),
    }
}

fn client() -> SmtpClient {
    // EHLO [127.0.0.1]: the local host name is never disclosed.
    SmtpClient::new().pipelining(false)
}

async fn timed<T>(
    limit: Duration,
    fut: impl std::future::Future<Output = Result<T, SmtpError>>,
) -> Result<T, ProviderError> {
    match tokio::time::timeout(limit, fut).await {
        Ok(r) => r.map_err(|e| before_data(&e)),
        Err(_) => Err(
            ProviderError::transient("The mail server did not respond in time.")
                .with_diagnostic("timeout:smtp"),
        ),
    }
}

impl Connector {
    /// Connects, completes TLS (implicit or mandatory STARTTLS) and EHLO. No AUTH yet.
    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn open_smtp_at(
        &self,
        endpoint: &ValidatedEndpoint,
    ) -> Result<SmtpSession, ConnectFailure> {
        let fail = |e: ProviderError| ConnectFailure {
            stage: Stage::Connect,
            error: e,
            tls: None,
        };
        let limit = self.timeouts.connect;
        let tls = self.client_tls().await.map_err(fail)?;
        let server_name =
            offtray_tls::server_name(&endpoint.tls_name()).map_err(|e| fail(tls_error(&e)))?;
        let tcp = match tokio::time::timeout(limit, TcpStream::connect(endpoint.addr)).await {
            Ok(Ok(tcp)) => tcp,
            Ok(Err(e)) => return Err(fail(connect_error(&e))),
            Err(_) => {
                return Err(fail(
                    ProviderError::transient("The mail server did not respond in time.")
                        .with_diagnostic("timeout:connect"),
                ));
            }
        };
        let _ = tcp.set_nodelay(true);
        let tcp = match endpoint.security {
            TransportSecurity::Tls => tcp,
            TransportSecurity::Starttls => {
                let plain = timed(limit, SmtpTransport::new(client(), BufReader::new(tcp)))
                    .await
                    .map_err(fail)?;
                // Mandatory STARTTLS: absent or refused is a TLS failure.
                let stream = match tokio::time::timeout(limit, plain.starttls()).await {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(SmtpError::Io(_))) | Err(_) => {
                        return Err(fail(
                            ProviderError::transient(safe_message(ErrorCategory::Transient))
                                .with_diagnostic("smtp:connection"),
                        ));
                    }
                    Ok(Err(_)) => {
                        return Err(fail(
                            ProviderError::new(
                                ErrorCategory::Tls,
                                safe_message(ErrorCategory::Tls),
                            )
                            .with_diagnostic("tls:starttls-unavailable"),
                        ));
                    }
                };
                // Bytes after the STARTTLS reply arrived in plaintext
                // (response injection): give up rather than read them later.
                if !stream.buffer().is_empty() {
                    return Err(fail(
                        ProviderError::new(ErrorCategory::Tls, safe_message(ErrorCategory::Tls))
                            .with_diagnostic("tls:starttls-injection"),
                    ));
                }
                stream.into_inner()
            }
        };
        let secured = match tokio::time::timeout(limit, tls.connect(server_name, tcp)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => return Err(fail(tls_error(&e))),
            Err(_) => {
                return Err(fail(
                    ProviderError::transient("The mail server did not respond in time.")
                        .with_diagnostic("timeout:tls"),
                ));
            }
        };
        let info = offtray_tls::describe(secured.get_ref().1);
        let builder = match endpoint.security {
            TransportSecurity::Tls => client(),
            TransportSecurity::Starttls => client().without_greeting(),
        };
        let transport = timed(limit, SmtpTransport::new(builder, BufReader::new(secured)))
            .await
            .map_err(|e| ConnectFailure {
                stage: Stage::Connect,
                error: e,
                tls: info.clone(),
            })?;
        Ok(SmtpSession {
            transport,
            tls: info,
            command_timeout: self.timeouts.smtp_command,
        })
    }

    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn open_smtp(
        &self,
        cancel: &CancellationToken,
    ) -> Result<SmtpSession, ConnectFailure> {
        let endpoint = self
            .resolve(EndpointRole::Smtp)
            .await
            .map_err(|e| ConnectFailure {
                stage: Stage::Resolve,
                error: e,
                tls: None,
            })?;
        let mut session = tokio::select! {
            () = cancel.cancelled() => return Err(ConnectFailure { stage: Stage::Connect, error: ProviderError::cancelled(), tls: None }),
            r = self.open_smtp_at(&endpoint) => r?,
        };
        tokio::select! {
            () = cancel.cancelled() => Err(ConnectFailure { stage: Stage::Auth, error: ProviderError::cancelled(), tls: session.tls.clone() }),
            r = session.authenticate(self.smtp_login(), &self.password) => r.map(|()| session),
        }
    }
}

impl SmtpSession {
    /// AUTH PLAIN, falling back to LOGIN when PLAIN is not offered.
    #[allow(
        clippy::result_large_err,
        reason = "rare setup failure carrying its TLS details"
    )]
    pub async fn authenticate(
        &mut self,
        username: &str,
        password: &str,
    ) -> Result<(), ConnectFailure> {
        let creds = Credentials::new(username.to_owned(), password.to_owned());
        let fail = |e: ProviderError, tls: &Option<TlsInfo>| ConnectFailure {
            stage: Stage::Auth,
            error: e,
            tls: tls.clone(),
        };
        let limit = self.command_timeout;
        let mut last = None;
        for mechanism in [Mechanism::Plain, Mechanism::Login] {
            match tokio::time::timeout(limit, self.transport.auth(mechanism, &creds)).await {
                Ok(Ok(r)) if reply_code(&r) == 235 => return Ok(()),
                Ok(Ok(_)) => {
                    last = Some(
                        ProviderError::auth(safe_message(ErrorCategory::Auth))
                            .with_diagnostic("smtp:auth"),
                    );
                }
                // 504/502: mechanism not supported; try the next one.
                Ok(Err(SmtpError::Permanent(r))) if matches!(reply_code(&r), 502 | 504) => {
                    last = Some(
                        ProviderError::unsupported(
                            "The server offers no supported sign-in method.",
                        )
                        .with_diagnostic(format!("smtp:{}", reply_code(&r))),
                    );
                }
                Ok(Err(SmtpError::Transient(r) | SmtpError::Permanent(r))) => {
                    let code = reply_code(&r);
                    let error = if (400..500).contains(&code) {
                        smtp_reply(code)
                    } else {
                        ProviderError::auth(safe_message(ErrorCategory::Auth))
                            .with_diagnostic(format!("smtp:auth:{code}"))
                    };
                    return Err(fail(error, &self.tls));
                }
                Ok(Err(e)) => return Err(fail(before_data(&e), &self.tls)),
                Err(_) => {
                    return Err(fail(
                        ProviderError::transient("The mail server did not respond in time.")
                            .with_diagnostic("timeout:smtp"),
                        &self.tls,
                    ));
                }
            }
        }
        Err(fail(
            last.unwrap_or_else(|| ProviderError::auth(safe_message(ErrorCategory::Auth))),
            &self.tls,
        ))
    }

    /// QUIT, best effort and bounded.
    pub async fn quit(mut self) {
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            self.transport.get_mut().command(QuitCommand),
        )
        .await;
    }
}

/// The message data with dot-stuffing and the line ending normalized.
struct Body<'a>(&'a str);

impl fmt::Display for Body<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for line in self.0.split_inclusive('\n') {
            if line.starts_with('.') {
                f.write_str(".")?;
            }
            f.write_str(line)?;
        }
        if !self.0.ends_with('\n') {
            f.write_str("\r\n")?;
        }
        Ok(())
    }
}

struct Raw(&'static str);

impl fmt::Display for Raw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

fn rejected(error: &ProviderError, rejected_recipients: Vec<String>) -> SendOutcome {
    SendOutcome {
        status: SendStatus::Rejected,
        sent_copy: SentCopy::None,
        rejected_recipients,
        error: Some(OutcomeError {
            category: error.category,
            message: error.message.clone(),
        }),
    }
}

fn valid_recipient(address: &str) -> Option<EmailAddress> {
    let ok = address.len() <= 320
        && address
            .split_once('@')
            .is_some_and(|(l, d)| !l.is_empty() && !d.is_empty())
        && !address.contains(['<', '>', '"', ',', ';', '(', ')', '\\', '[', ']']);
    if ok {
        EmailAddress::new(address.to_owned()).ok()
    } else {
        None
    }
}

enum Submitted {
    Accepted {
        rejected_recipients: Vec<String>,
    },
    Rejected {
        error: ProviderError,
        rejected_recipients: Vec<String>,
    },
    Unknown(ProviderError),
}

async fn submit(
    session: &mut SmtpSession,
    from: EmailAddress,
    to: Vec<(String, EmailAddress)>,
    body: &str,
    data_timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Submitted, ProviderError> {
    let limit = session.command_timeout;
    let stream = session.transport.get_mut();
    macro_rules! step {
        ($fut:expr) => {
            tokio::select! {
                () = cancel.cancelled() => return Err(ProviderError::cancelled()),
                r = tokio::time::timeout(limit, $fut) => match r {
                    Ok(r) => r,
                    Err(_) => return Ok(Submitted::Rejected {
                        error: ProviderError::transient("The mail server did not respond in time.")
                            .with_diagnostic("timeout:smtp"),
                        rejected_recipients: Vec::new(),
                    }),
                },
            }
        };
    }
    if let Err(e) = step!(stream.command(MailCommand::new(Some(from), Vec::new()))) {
        return Ok(Submitted::Rejected {
            error: before_data(&e),
            rejected_recipients: Vec::new(),
        });
    }
    let mut refused = Vec::new();
    let mut first_refusal = None;
    let mut accepted = 0usize;
    for (text, address) in to {
        match step!(stream.command(RcptCommand::new(address, Vec::new()))) {
            Ok(_) => accepted += 1,
            Err(e @ (SmtpError::Transient(_) | SmtpError::Permanent(_))) => {
                first_refusal.get_or_insert_with(|| before_data(&e));
                refused.push(text);
            }
            Err(e) => {
                return Ok(Submitted::Rejected {
                    error: before_data(&e),
                    rejected_recipients: Vec::new(),
                });
            }
        }
    }
    if accepted == 0 {
        return Ok(Submitted::Rejected {
            error: first_refusal
                .unwrap_or_else(|| ProviderError::permanent("Every recipient was refused.")),
            rejected_recipients: refused,
        });
    }
    match step!(stream.command(DataCommand)) {
        Ok(r) if reply_code(&r) == 354 => {}
        Ok(r) => {
            return Ok(Submitted::Rejected {
                error: smtp_reply(reply_code(&r)),
                rejected_recipients: refused,
            });
        }
        Err(e) => {
            return Ok(Submitted::Rejected {
                error: before_data(&e),
                rejected_recipients: refused,
            });
        }
    }
    // Until the end-of-data marker is written the server cannot have
    // accepted anything.
    if let Err(e) = step!(stream.send_command(Body(body))) {
        return Ok(Submitted::Rejected {
            error: ProviderError::transient(
                "The connection was lost before the message was complete.",
            )
            .with_diagnostic(before_data(&e).diagnostic.unwrap_or_default()),
            rejected_recipients: refused,
        });
    }
    // From here on the outcome may be ambiguous; cancellation is no longer
    // honoured (it would hide a possibly accepted message), the bounded
    // data timeout is.
    let unknown = |diagnostic: &str| {
        Submitted::Unknown(
            ProviderError::ambiguous("The connection was lost after the message was transmitted.")
                .with_diagnostic(diagnostic.to_owned()),
        )
    };
    match tokio::time::timeout(limit, stream.send_command(Raw(".\r\n"))).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => return Ok(unknown("smtp:after-data:write")),
        Err(_) => return Ok(unknown("smtp:after-data:timeout")),
    }
    match tokio::time::timeout(data_timeout, stream.read_response()).await {
        Ok(Ok(r)) if (200..300).contains(&reply_code(&r)) => Ok(Submitted::Accepted {
            rejected_recipients: refused,
        }),
        Ok(Ok(r) | Err(SmtpError::Transient(r) | SmtpError::Permanent(r))) => {
            Ok(Submitted::Rejected {
                error: smtp_reply(reply_code(&r)),
                rejected_recipients: refused,
            })
        }
        Ok(Err(_)) => Ok(unknown("smtp:after-data:closed")),
        Err(_) => Ok(unknown("smtp:after-data:timeout")),
    }
}

#[allow(clippy::too_many_lines)]
pub(crate) async fn send(
    adapter: &ImapSmtpAdapter,
    request: SendRequest,
    cancel: &CancellationToken,
) -> Result<SendOutcome, ProviderError> {
    if cancel.is_cancelled() {
        return Err(ProviderError::cancelled());
    }
    let refuse = |message: &str| rejected(&ProviderError::permanent(message), Vec::new());
    if request.identity_key != PRIMARY_IDENTITY_KEY {
        return Ok(refuse("This account cannot send as the selected identity."));
    }
    if !request
        .envelope
        .from
        .eq_ignore_ascii_case(&adapter.config.email_address)
    {
        return Ok(refuse(
            "The sender address does not belong to this account.",
        ));
    }
    let Some(from) = valid_recipient(&request.envelope.from) else {
        return Ok(refuse("The sender address is invalid."));
    };
    let recipients: Option<Vec<(String, EmailAddress)>> = request
        .envelope
        .to
        .iter()
        .map(|a| valid_recipient(a).map(|e| (a.clone(), e)))
        .collect();
    let Some(recipients) = recipients.filter(|r| !r.is_empty()) else {
        return Ok(refuse("The recipient list is invalid."));
    };
    let Ok(body) = std::str::from_utf8(&request.raw) else {
        return Ok(refuse("Only 7-bit or UTF-8 message data can be submitted."));
    };

    let mut session = match adapter.connector.open_smtp(cancel).await {
        Ok(s) => s,
        Err(f) if f.error.is_cancelled() => return Err(f.error),
        // Nothing was transmitted: definitely not sent.
        Err(f) => return Ok(rejected(&f.error, Vec::new())),
    };
    let result = submit(
        &mut session,
        from,
        recipients,
        body,
        adapter.runtime.timeouts.smtp_data,
        cancel,
    )
    .await;
    match result {
        Err(e) => Err(e),
        Ok(Submitted::Rejected {
            error,
            rejected_recipients,
        }) => {
            session.quit().await;
            Ok(rejected(&error, rejected_recipients))
        }
        Ok(Submitted::Unknown(error)) => {
            tracing::warn!(
                operation = "send",
                outcome = "unknown",
                "submission outcome unknown"
            );
            Ok(SendOutcome {
                status: SendStatus::Unknown,
                sent_copy: SentCopy::None,
                rejected_recipients: Vec::new(),
                error: Some(OutcomeError {
                    category: error.category,
                    message: error.message,
                }),
            })
        }
        Ok(Submitted::Accepted {
            rejected_recipients,
        }) => {
            session.quit().await;
            if !rejected_recipients.is_empty() {
                tracing::warn!(
                    operation = "send",
                    rejected = rejected_recipients.len(),
                    "some recipients were refused"
                );
            }
            let sent_copy = if adapter.automatic_sent_copy {
                SentCopy::Provider
            } else if crate::mutations::append_sent_copy(adapter, &request.raw, cancel).await {
                SentCopy::Appended
            } else {
                SentCopy::None
            };
            if let Some(draft) = &request.draft_key
                && let Err(e) = crate::mutations::delete_draft(adapter, draft, cancel).await
            {
                tracing::warn!(
                    operation = "send",
                    category = e.category.as_str(),
                    "draft not removed after send"
                );
            }
            Ok(SendOutcome {
                status: SendStatus::Accepted,
                sent_copy,
                rejected_recipients,
                error: None,
            })
        }
    }
}
