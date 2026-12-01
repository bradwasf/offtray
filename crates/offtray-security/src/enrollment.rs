//! Device enrolment: redeem a one-time code or a recovery code and sign the
//! device in with a new session.
//!
//! The HTTP layer validates the request body (`Validate::validate`) and
//! applies the rate limits before calling these functions.

use offtray_contracts::api::{DeviceKind, EnrollRequest, RecoverySignIn};

use crate::codes::{CodeError, CodeManager, CodePurpose, CodeRedemption, CodeRejection};
use crate::recovery::{RecoveryCodeManager, RecoveryError};
use crate::sessions::{CreatedSession, SessionError, SessionManager};

#[derive(Debug, thiserror::Error)]
pub enum EnrollError {
    #[error(transparent)]
    Code(#[from] CodeError),
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
    #[error(transparent)]
    Session(#[from] SessionError),
}

#[derive(Debug)]
pub enum EnrollOutcome {
    /// The device is signed in. `purpose` tells the server whether this was
    /// the owner's first enrolment (record it; stop accepting setup codes).
    Enrolled {
        session: Box<CreatedSession>,
        purpose: CodePurpose,
    },
    Rejected(CodeRejection),
}

/// `POST /auth/enroll`: redeem a console setup code or a pairing code for
/// one of `accept` and create a session of `kind` (`Browser`, or `Desktop`
/// for the desktop app in client mode).
pub async fn enroll_with_code(
    codes: &CodeManager,
    sessions: &SessionManager,
    request: &EnrollRequest,
    accept: &[CodePurpose],
    kind: DeviceKind,
) -> Result<EnrollOutcome, EnrollError> {
    match codes.redeem(&request.code, accept).await? {
        CodeRedemption::Rejected(r) => Ok(EnrollOutcome::Rejected(r)),
        CodeRedemption::Redeemed(record) => {
            // A pairing code passes on its minter's sign-in time (never fresher).
            let session = sessions
                .create_authenticated_at(kind, &request.device_name, record.authenticated_at)
                .await?;
            Ok(EnrollOutcome::Enrolled {
                session: Box::new(session),
                purpose: record.purpose,
            })
        }
    }
}

/// `POST /auth/recovery`: consume a recovery code and create a session.
/// `None` when the code is not valid.
pub async fn sign_in_with_recovery_code(
    recovery: &RecoveryCodeManager,
    sessions: &SessionManager,
    request: &RecoverySignIn,
    kind: DeviceKind,
) -> Result<Option<CreatedSession>, EnrollError> {
    if !recovery.redeem(&request.code).await? {
        return Ok(None);
    }
    Ok(Some(sessions.create(kind, &request.device_name).await?))
}
