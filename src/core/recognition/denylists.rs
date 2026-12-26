//! Role/shared mailbox denylist and 80+ freemail domain filter for recognition.
use crate::core::orgs::normalize_domain;

const ROLE_LOCALS: &str = "\
abuse accounts admin billing calendar careers contact customerservice design engineering \
feedback finance hello help helpdesk hostmaster hr info it jobs legal marketing media \
no-reply noreply notifications office ops postmaster press privacy product sales security \
service support team webmaster";

const ROLE_PREFIXES: &str = "no-reply- noreply- operations- ops- support- team-";
const ROLE_SUFFIXES: &str = "-admin -alerts -all -bot -dl -group -list -ops -support -team";

/// Consumer freemail and ISP domains excluded from organization affiliation suggestions (86 entries).
pub const FREEMAIL_DOMAINS: &str = "\
126.com 163.com abv.bg alice.it aol.com arcor.de att.net bell.net bigpond.com bol.com.br \
btinternet.com charter.net comcast.net cox.net daum.net earthlink.net fastmail.com free.fr \
freenet.de globo.com gmail.com gmx.com gmx.de googlemail.com hey.com hotmail.co.uk hotmail.com \
hotmail.de hotmail.fr icloud.com ig.com.br inbox.com interia.pl laposte.net libero.it \
live.co.uk live.com mac.com mail.com mail.ru me.com msn.com naver.com o2.pl onet.pl \
optusnet.com.au orange.fr outlook.com outlook.in pm.me proton.me protonmail.com qq.com \
rambler.ru rediffmail.com rogers.com sbcglobal.net seznam.cz sfr.fr shaw.ca sina.com sky.com \
t-online.de talktalk.net telus.net terra.com.br tiscali.it tuta.io tutanota.com uol.com.br \
verizon.net virgilio.it virginmedia.com wanadoo.fr web.de wp.pl xtra.co.nz yahoo.co.in \
yahoo.co.jp yahoo.co.uk yahoo.com yahoo.de yahoo.fr yandex.com yandex.ru ymail.com zoho.com";

/// Normalizes an email address into `(local, domain)` if syntactically valid.
pub fn split_email(raw: &str) -> Option<(String, String)> {
    let trim = |c: char| {
        matches!(
            c,
            '<' | '>' | ',' | '.' | ';' | ':' | ')' | '(' | '"' | '\''
        )
    };
    let clean = raw.trim().trim_matches(trim);
    if clean.is_empty() || clean.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain) = clean.split_once('@')?;
    let bad = local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..");
    if bad {
        return None;
    }
    let domain = normalize_domain(domain).unwrap_or_else(|_| domain.to_ascii_lowercase());
    Some((local.to_ascii_lowercase(), domain))
}

/// Canonical `local@domain` form of an accepted address (brackets, quotes and case removed).
pub fn canonical_email(raw: &str) -> Option<String> {
    split_email(raw).map(|(local, domain)| format!("{local}@{domain}"))
}

/// Email comparison key, falling back to ASCII lowercase when canonical parsing fails.
pub fn email_match_key(email: &str) -> String {
    canonical_email(email).unwrap_or_else(|| email.to_ascii_lowercase())
}

/// Returns true for shared or role mailboxes that must never bind to an individual person.
pub fn is_shared_or_role_mailbox(email: &str) -> bool {
    let Some((local, _)) = split_email(email) else {
        return true;
    };
    let base = local.split('+').next().unwrap_or(&local);
    ROLE_LOCALS.split_ascii_whitespace().any(|r| r == base)
        || ROLE_PREFIXES
            .split_ascii_whitespace()
            .any(|p| base.starts_with(p))
        || ROLE_SUFFIXES
            .split_ascii_whitespace()
            .any(|s| base.ends_with(s))
}

/// Returns true if `domain` is a known consumer freemail or ISP mailbox domain.
pub fn is_freemail_domain(domain: &str) -> bool {
    let norm = domain.trim().to_ascii_lowercase();
    FREEMAIL_DOMAINS.split_ascii_whitespace().any(|d| d == norm)
}

/// Extracts a normalized non-freemail organization domain from an email address, if eligible.
pub fn org_domain(email: &str) -> Option<String> {
    let (_, domain) = split_email(email)?;
    (!is_freemail_domain(&domain)).then_some(domain)
}
