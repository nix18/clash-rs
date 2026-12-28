use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, OnceLock, Weak},
};

use crate::app::remote_content_manager::providers::rule_provider::{
    RuleProvider, ThreadSafeRuleProvider,
};

type WeakRuleProvider = Weak<dyn RuleProvider + Send + Sync>;

/// Rule providers that `rule-set:` entries in the DNS config refer to. The
/// router creates them after the resolver, so nothing matches until `bind`.
/// The references are weak because providers hold the resolver.
#[derive(Clone, Default)]
pub struct RuleSets(Arc<OnceLock<HashMap<String, WeakRuleProvider>>>);

impl RuleSets {
    pub fn bind(&self, providers: &HashMap<String, ThreadSafeRuleProvider>) {
        let _ = self.0.set(
            providers
                .iter()
                .map(|(name, provider)| (name.clone(), Arc::downgrade(provider)))
                .collect(),
        );
    }

    /// Whether any of the rule sets `names` contains `domain`.
    pub fn matches(&self, names: &[String], domain: &str) -> bool {
        let Some(providers) = self.0.get().filter(|_| !names.is_empty()) else {
            return false;
        };
        names
            .iter()
            .filter_map(|name| providers.get(name)?.upgrade())
            .any(|provider| provider.search_domain(domain))
    }

    /// Whether any of the rule sets `names` contains `ip`.
    pub fn matches_ip(&self, names: &[String], ip: IpAddr) -> bool {
        let Some(providers) = self.0.get().filter(|_| !names.is_empty()) else {
            return false;
        };
        names
            .iter()
            .filter_map(|name| providers.get(name)?.upgrade())
            .any(|provider| provider.search_ip(ip))
    }
}
