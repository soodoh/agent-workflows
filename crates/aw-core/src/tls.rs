use std::sync::Once;

static INIT_TLS: Once = Once::new();

/// Installs the pure-Rust `ring` crypto provider for `rustls` once per process.
/// Intentionally uses `ring` to avoid OpenSSL and CMake/`aws-lc-sys` build
/// dependencies across macOS and static Linux `musl` targets.
pub fn init_tls_provider() {
    INIT_TLS.call_once(|| {
        #[allow(deprecated)]
        let provider = rustls::crypto::ring::default_provider();
        let _ = provider.install_default();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_ring_rustls_provider_idempotently() {
        init_tls_provider();
        init_tls_provider();
        assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    }
}
