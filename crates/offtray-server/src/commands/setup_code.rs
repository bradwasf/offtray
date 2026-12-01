//! `offtray-server setup-code`: a new one-time code on the console.
//!
//! Before the owner enrolled: a new owner setup code (the previous one stops
//! working). Afterwards: a pairing code, the console's way back in for the
//! person who controls this machine (any other active pairing code stops
//! working).

use std::sync::Arc;

use offtray_contracts::provider::{Clock, SystemClock};
use offtray_security::redact::SecurityEvent;

use super::{Failure, blocking, load_config, load_keys, open_store};
use crate::auth::Auth;
use crate::cli::Locate;

pub async fn setup_code(locate: Locate) -> Result<(), Failure> {
    let (config, _) = load_config(&locate)?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let cfg = config.clone();
    let keys = blocking(move || load_keys(&cfg)).await??;
    let store = open_store(&config, &keys, Arc::clone(&clock)).await?;
    let auth = Auth::new(store.clone(), clock, crate::startup::user_handle(&keys))
        .map_err(|_| Failure::new("internal error"))?;
    let enrolled = store
        .read(|rx| rx.owner().enrolled())
        .await
        .map_err(|e| Failure::new(format!("The database could not be read ({}).", e.code())))?;
    let result = if enrolled {
        let issued = auth
            .codes
            .mint_pairing(None)
            .await
            .map_err(|_| Failure::new("Could not create a pairing code."))?;
        crate::console::deliver_code(
            "Pairing code",
            issued.code.expose(),
            "This server already has an owner. Enter this code on the sign-in screen of a\n  device to sign it in. It works once and expires in 10 minutes; any other\n  pairing code stopped working.",
            &config.data_dir,
            crate::console::stderr_is_terminal(),
        )
        .map(|_| ())
        .map_err(|e| Failure::new(format!("Could not write the code file: {e}.")))
    } else {
        let issued = auth
            .codes
            .mint_owner_setup()
            .await
            .map_err(|_| Failure::new("Could not create a setup code."))?;
        auth.record(SecurityEvent::OwnerSetupCodeIssued).await;
        crate::console::deliver_code(
            "Owner setup code",
            issued.code.expose(),
            "Open the web interface and enter this code to become the owner of this\n  server. It works once and expires in 24 hours; the previous setup code no\n  longer works.",
            &config.data_dir,
            crate::console::stderr_is_terminal(),
        )
        .map(|_| ())
        .map_err(|e| Failure::new(format!("Could not write the code file: {e}.")))
    };
    let _ = store.close().await;
    result
}
