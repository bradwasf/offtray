//! `offtray-server init`.

use std::net::{Ipv4Addr, SocketAddr};

use offtray_security::keys::{KeyMaterial, KeyMaterialOrigin};

use super::{Failure, blocking, show};
use crate::cli::InitArgs;
use crate::config::{
    self, AccessConfig, CONFIG_FILE, Config, DEFAULT_PORT, KeySource, KeysConfig, ListenConfig,
    ServerConfig,
};
use crate::console::say;
use crate::meta;

fn has_entries(dir: &std::path::Path) -> bool {
    // An unreadable directory counts as not empty.
    !std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none())
}

#[allow(clippy::too_many_lines)] // one linear sequence of checks and steps
pub async fn init(args: InitArgs) -> Result<(), Failure> {
    let data_dir = match &args.data_dir {
        Some(d) => {
            config::absolute(d).map_err(|_| Failure::new("The --data-dir path is not usable."))?
        }
        None => config::default_data_dir()
            .ok_or_else(|| Failure::new("Cannot find the home directory; pass --data-dir."))?,
    };
    let config_file = data_dir.join(CONFIG_FILE);
    if config_file.exists() {
        return Err(Failure::new(format!(
            "{} already exists. Nothing was changed.\nTo start the server: {} run{}",
            show(&config_file),
            meta::BINARY,
            if args.data_dir.is_some() {
                format!(" --data-dir {}", show(&data_dir))
            } else {
                String::new()
            }
        )));
    }
    if data_dir.exists() && has_entries(&data_dir) {
        return Err(Failure::new(format!(
            "{} is not empty. Choose an empty or new directory with --data-dir. Nothing was changed.",
            show(&data_dir)
        )));
    }
    let listen = args
        .listen
        .unwrap_or_else(|| SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_PORT)));
    if !listen.ip().is_loopback() && !args.allow_non_loopback {
        return Err(Failure::new(
            "A listen address other than loopback needs --allow-non-loopback. Nothing was changed.",
        ));
    }
    let use_keychain = cfg!(target_os = "macos") && !args.key_files && args.key_dir.is_none();
    let keys = if use_keychain {
        KeysConfig {
            source: KeySource::Keychain,
            key_dir: None,
            keychain_service: Some(
                args.keychain_service
                    .clone()
                    .unwrap_or_else(|| config::default_keychain_service(&data_dir)),
            ),
        }
    } else {
        let key_dir = match &args.key_dir {
            Some(k) => config::absolute(k)
                .map_err(|_| Failure::new("The --key-dir path is not usable."))?,
            None => config::default_key_dir(&data_dir),
        };
        if key_dir.starts_with(&data_dir) || data_dir.starts_with(&key_dir) {
            return Err(Failure::new(
                "The key directory must be outside the data directory. Nothing was changed.",
            ));
        }
        if key_dir.exists() && has_entries(&key_dir) {
            return Err(Failure::new(format!(
                "{} already contains files. Refusing to overwrite keys; choose another --key-dir. Nothing was changed.",
                show(&key_dir)
            )));
        }
        KeysConfig {
            source: KeySource::Files,
            key_dir: Some(key_dir),
            keychain_service: None,
        }
    };

    config::ensure_private_dir(&data_dir)
        .map_err(|e| Failure::new(format!("Could not create {}: {e}", show(&data_dir))))?;

    let config = Config {
        data_dir: data_dir.clone(),
        keys: keys.clone(),
        listen: ListenConfig {
            address: listen,
            allow_non_loopback: args.allow_non_loopback,
            tls_cert: None,
            tls_key: None,
        },
        access: AccessConfig::default(),
        server: ServerConfig {
            demo: args.demo,
            log: Some("normal".to_owned()),
            web_root: None,
        },
        backup: config::BackupConfig::default(),
    };
    config
        .check()
        .map_err(|e| Failure::new(format!("{e}. Nothing was changed.")))?;

    // Keys: three independent 256-bit values.
    let (dir, data) = (keys.key_dir.clone(), data_dir.clone());
    let service = config.keychain_service();
    let created = blocking(move || -> Result<(), Failure> {
        let (_material, origin): (KeyMaterial, KeyMaterialOrigin) = match dir {
            Some(dir) => KeyMaterial::load_or_create_in_dir(&dir, &data)
                .map_err(|e| Failure::new(format!("Could not create the key files: {e}.")))?,
            None => keychain_create(&service)?,
        };
        if origin == KeyMaterialOrigin::Loaded {
            return Err(Failure::new(
                "Keys for this location already exist; they were left untouched. Use another --keychain-service or --key-dir.",
            ));
        }
        Ok(())
    })
    .await?;
    if let Err(e) = created {
        let _ = std::fs::remove_dir(&data_dir);
        return Err(e);
    }

    if let Some(dir) = &keys.key_dir {
        let key_file = dir.join(config::SECRET_STORE_KEY_FILE);
        let mut key = zeroize::Zeroizing::new([0u8; 32]);
        offtray_security::tokens::fill_random(key.as_mut())
            .map_err(|_| Failure::new("The random number generator failed."))?;
        config::write_new_private(&key_file, key.as_ref())
            .map_err(|e| Failure::new(format!("Could not create {}: {e}", show(&key_file))))?;
    }

    config::write_new_private(&config_file, config.to_commented_toml().as_bytes())
        .map_err(|e| Failure::new(format!("Could not write {}: {e}", show(&config_file))))?;

    let where_keys = match &keys.source {
        KeySource::Keychain => format!(
            "in your login keychain (service {})",
            config.keychain_service()
        ),
        KeySource::Files => format!(
            "in {} (each file 0600; back this directory up separately, never next to the data)",
            keys.key_dir.as_deref().map_or_else(String::new, show)
        ),
    };
    let run_cmd = if args.data_dir.is_some() {
        format!("{} run --data-dir {}", meta::BINARY, show(&data_dir))
    } else {
        format!("{} run", meta::BINARY)
    };
    say(&format!(
        "Offtray is set up.\n\n  Data directory:  {} (0700)\n  Keys:            {}\n  Configuration:   {}\n\nNext steps:\n  1. Start the server:  {run_cmd}\n  2. It shows a one-time setup code: printed in the terminal, or, when it runs\n     as a service (no terminal), in setup-code.txt in the data directory\n     (readable only by the server's user; `offtray-server setup-code` in a\n     terminal prints a fresh one). Open http://{} in a browser on this\n     machine and enter the code to become the owner.\n  3. To use it from your other devices, put HTTPS in front of it (for example\n     Tailscale Serve) and register that address under Settings > Hosting.\n\nWithout the keys the data cannot be read: keep a copy of them somewhere safe.",
        show(&data_dir),
        where_keys,
        show(&config_file),
        config.listen.address
    ));
    Ok(())
}

#[cfg(target_os = "macos")]
fn keychain_create(service: &str) -> Result<(KeyMaterial, KeyMaterialOrigin), Failure> {
    KeyMaterial::load_or_create_in_keychain(service)
        .map_err(|e| Failure::new(format!("Could not create the keys in the Keychain: {e}.")))
}

#[cfg(not(target_os = "macos"))]
fn keychain_create(_: &str) -> Result<(KeyMaterial, KeyMaterialOrigin), Failure> {
    Err(Failure::new("The Keychain is only available on macOS."))
}
