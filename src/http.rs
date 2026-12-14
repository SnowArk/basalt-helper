//! 共享 HTTP/HTTPS 客户端（基于 Windows 原生 Schannel TLS，自动兼容 HTTPS 与系统根证书）。

use std::sync::{Arc, OnceLock};

use native_tls::TlsConnector;
use ureq::{Agent, AgentBuilder};

static AGENT: OnceLock<Agent> = OnceLock::new();

pub fn agent() -> &'static Agent {
    AGENT.get_or_init(|| {
        let mut builder = AgentBuilder::new();
        if let Ok(tls) = TlsConnector::new() {
            builder = builder.tls_connector(Arc::new(tls));
        }
        builder.build()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_builds_with_native_tls() {
        let _a = agent();
        assert!(TlsConnector::new().is_ok());
    }
}
