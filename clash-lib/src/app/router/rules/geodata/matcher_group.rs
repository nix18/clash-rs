use crate::{
    app::{
        geodata::geodata_proto::{Domain, domain::Type},
        router::rules::geodata::str_matcher::{Matcher, try_new_matcher},
    },
    common::{domain_trie::DomainSuffixTrie, succinct_set::DomainSet},
};
use aho_corasick::AhoCorasick;
use std::collections::HashSet;

pub trait DomainGroupMatcher: Send + Sync {
    fn apply(&self, domain: &str) -> bool;
}

/// Returns whether a raw domain contains `DomainSet` wildcard syntax bytes.
fn has_wildcard_byte(s: &str) -> bool {
    s.bytes().any(|b| b == b'+' || b == b'*')
}

fn reversed_lower_bytes(s: &str) -> Vec<u8> {
    s.as_bytes()
        .iter()
        .rev()
        .map(u8::to_ascii_lowercase)
        .collect()
}

pub struct SuccinctMatcherGroup {
    exact: DomainSet,
    suffix: DomainSet,
    fallback_exact: HashSet<String>,
    fallback_suffix: Option<DomainSuffixTrie<()>>,
    plain_ac: Option<AhoCorasick>,
    regex_matchers: Vec<Box<dyn Matcher>>,
    not: bool,
}

impl SuccinctMatcherGroup {
    pub fn try_new(domains: Vec<Domain>, not: bool) -> Result<Self, crate::Error> {
        let mut exact_keys = Vec::new();
        let mut suffix_keys = Vec::new();
        let mut fallback_exact = HashSet::new();
        let mut fallback_suffix: Option<DomainSuffixTrie<()>> = None;
        let mut plain_patterns = Vec::new();
        let mut regex_matchers = Vec::new();

        for domain in domains {
            let t = Type::try_from(domain.r#type).map_err(|x| {
                crate::Error::InvalidConfig(format!("invalid domain type: {x}"))
            })?;

            match t {
                Type::Plain => {
                    plain_patterns.push(domain.value);
                }
                Type::Regex => {
                    let matcher = try_new_matcher(domain.value, t)?;
                    regex_matchers.push(matcher);
                }
                Type::Domain => {
                    let normalized = domain.value.trim().trim_matches('.');
                    if !normalized.is_empty() && !has_wildcard_byte(normalized) {
                        let rev = reversed_lower_bytes(normalized);
                        let mut sub = Vec::with_capacity(rev.len() + 2);
                        sub.extend_from_slice(&rev);
                        sub.extend_from_slice(b".+");
                        suffix_keys.push(rev);
                        suffix_keys.push(sub);
                    } else {
                        fallback_suffix
                            .get_or_insert_with(DomainSuffixTrie::new)
                            .insert(&domain.value, ());
                    }
                }
                Type::Full => {
                    if !domain.value.is_empty() && !has_wildcard_byte(&domain.value)
                    {
                        exact_keys.push(reversed_lower_bytes(&domain.value));
                    } else {
                        fallback_exact.insert(domain.value.to_ascii_lowercase());
                    }
                }
            }
        }

        let plain_ac = if !plain_patterns.is_empty() {
            Some(
                aho_corasick::AhoCorasickBuilder::new()
                    .ascii_case_insensitive(true)
                    .build(&plain_patterns)
                    .map_err(|e| {
                        crate::Error::InvalidConfig(format!(
                            "geosite matcher build failed: {e}"
                        ))
                    })?,
            )
        } else {
            None
        };

        Ok(SuccinctMatcherGroup {
            exact: DomainSet::from_reversed_keys(exact_keys),
            suffix: DomainSet::from_reversed_keys(suffix_keys),
            fallback_exact,
            fallback_suffix,
            plain_ac,
            regex_matchers,
            not,
        })
    }
}

impl DomainGroupMatcher for SuccinctMatcherGroup {
    fn apply(&self, domain: &str) -> bool {
        let trimmed = domain.trim().trim_matches('.');
        let is_matched = self.exact.has(domain)
            || (!trimmed.is_empty() && self.suffix.has(trimmed))
            || (!self.fallback_exact.is_empty()
                && self.fallback_exact.contains(&domain.to_ascii_lowercase()))
            || self
                .fallback_suffix
                .as_ref()
                .is_some_and(|trie| trie.search(domain).is_some())
            || self.plain_ac.as_ref().is_some_and(|ac| ac.is_match(domain))
            || self.regex_matchers.iter().any(|m| m.matches(domain));

        if self.not { !is_matched } else { is_matched }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dom(t: Type, value: &str) -> Domain {
        Domain {
            r#type: t.into(),
            value: value.to_owned(),
            attribute: Vec::new(),
        }
    }

    #[test]
    fn matches_all_domain_types_and_edge_cases() -> anyhow::Result<()> {
        let group = SuccinctMatcherGroup::try_new(
            vec![
                dom(Type::Domain, "google.com"),
                dom(Type::Domain, ".cn"),
                dom(Type::Full, "exact.example.org"),
                dom(Type::Full, "plus+host.test"),
                dom(Type::Plain, "keyword"),
                dom(Type::Regex, r"^api-\d+\.svc\.local$"),
            ],
            false,
        )?;

        // Suffix matches exact, subdomain, uppercase, and trailing dot.
        assert!(group.apply("google.com"));
        assert!(group.apply("WWW.GOOGLE.COM"));
        assert!(group.apply("a.b.google.com."));
        assert!(group.apply("baidu.cn"));
        assert!(!group.apply("notgoogle.com"));
        assert!(!group.apply("google.com.org"));

        // Exact matches only exact (case-insensitive), not subdomains or dots.
        assert!(group.apply("exact.example.org"));
        assert!(group.apply("EXACT.EXAMPLE.ORG"));
        assert!(!group.apply("sub.exact.example.org"));
        assert!(!group.apply("exact.example.org."));

        // Literal '+' falls back safely and does not act as a wildcard.
        assert!(group.apply("plus+host.test"));
        assert!(!group.apply("sub.host.test"));

        // Plain & regex matchers.
        assert!(group.apply("my-keyword-site.net"));
        assert!(group.apply("api-42.svc.local"));
        assert!(!group.apply("api-ab.svc.local"));

        Ok(())
    }
}
