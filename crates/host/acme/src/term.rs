//! When a certificate is to be renewed.

use std::time::{Duration, SystemTime};

use instant_acme::{Account, CertificateIdentifier};
use rustls::pki_types::CertificateDer;
use x509_parser::parse_x509_certificate;

/// How long a certificate lasts, and when another is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Term {
    until: SystemTime,
    /// How its authority knows it, if it can be asked when to renew it.
    id: Option<CertificateIdentifier<'static>>,
    /// When it is renewed.
    due: SystemTime,
    /// Until when that is not asked again.
    asked: Option<SystemTime>,
}

impl Term {
    /// The one that `certificate` says.
    pub(crate) fn of(certificate: &CertificateDer<'_>) -> Option<Self> {
        let (_rest, read) = parse_x509_certificate(certificate).ok()?;
        let at = |time: x509_parser::time::ASN1Time| {
            let seconds = u64::try_from(time.timestamp()).ok()?;
            SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
        };
        let validity = read.validity();
        let (from, until) = (at(validity.not_before)?, at(validity.not_after)?);
        let id = CertificateIdentifier::try_from(certificate);
        Self::lasting(from, until, id.ok().map(CertificateIdentifier::into_owned))
    }

    /// One `from` a moment `until` another, renewed once a third of it is
    /// left, unless its authority says otherwise.
    fn lasting(
        from: SystemTime,
        until: SystemTime,
        id: Option<CertificateIdentifier<'static>>,
    ) -> Option<Self> {
        let left = until.duration_since(from).ok()?.checked_div(3)?;
        Some(Self {
            until,
            id,
            due: until.checked_sub(left)?,
            asked: None,
        })
    }

    /// How to tell the authority that another replaces it, if the authority
    /// said when to renew it: one that did not does not take that.
    pub(crate) fn id(&self) -> Option<&CertificateIdentifier<'static>> {
        self.id.as_ref().filter(|_| self.asked.is_some())
    }

    pub(crate) fn lasts_at(&self, now: SystemTime) -> bool {
        now < self.until
    }

    pub(crate) fn is_due(&self, now: SystemTime) -> bool {
        now >= self.due
    }

    /// Whether what the authority said last still goes at `now`.
    fn is_told_at(&self, now: SystemTime) -> bool {
        self.asked.is_some_and(|until| now < until)
    }

    /// Asks the authority of `account` when it is to be renewed, unless it
    /// was asked not long ago. It stays as it was when that does not say.
    pub(crate) async fn ask(&mut self, account: &Account) {
        let now = SystemTime::now();
        if self.is_told_at(now) {
            return;
        }
        let Some(id) = &self.id else { return };
        if let Ok((told, again)) = account.renewal_info(id).await {
            self.asked = now.checked_add(again);
            let window = told.suggested_window;
            self.follow((window.start.into(), window.end.into()), rand::random());
        }
    }

    /// Is renewed at a moment of the window between `start` and `end`, `share`
    /// of the way in, of all that a `u32` counts: each certificate at another,
    /// so that an authority is not asked for all at once. A moment that lies
    /// in the window already stays.
    fn follow(&mut self, (start, end): (SystemTime, SystemTime), share: u32) {
        if start <= self.due && self.due < end {
            return;
        }
        let long = end.duration_since(start).unwrap_or_default().as_secs();
        let into = u128::from(long)
            .saturating_mul(share.into())
            .checked_shr(u32::BITS)
            .and_then(|into| u64::try_from(into).ok())
            .unwrap_or_default();
        self.due = start
            .checked_add(Duration::from_secs(into))
            .unwrap_or(start);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::Term;

    fn at(hours: u64) -> SystemTime {
        let since = Duration::from_secs(hours.saturating_mul(3600));
        SystemTime::UNIX_EPOCH.checked_add(since).unwrap()
    }

    //= docs/https.md#certificates-from-an-authority
    //# A certificate is renewed when the authority says, or once a third of
    //# its time is left.
    #[test]
    fn a_certificate_is_renewed_once_a_third_of_its_time_is_left() {
        let term = Term::lasting(at(10), at(40), None).unwrap();
        assert!(!term.is_due(at(29)) && term.is_due(at(30)));
        assert!(term.lasts_at(at(39)) && !term.lasts_at(at(40)));
        assert_eq!(Term::lasting(at(2), at(1), None), None);
    }

    //= docs/https.md#certificates-from-an-authority
    //# A certificate is renewed when the authority says, or once a third of
    //# its time is left.
    #[test]
    fn a_certificate_is_renewed_in_the_window_its_authority_says() {
        let window = (at(20), at(24));
        let mut term = Term::lasting(at(10), at(40), None).unwrap();
        for (share, due) in [(0, at(20)), (1 << 31, at(22))] {
            let mut term = term.clone();
            term.follow(window, share);
            assert_eq!(term.due, due);
            term.follow(window, 1 << 30);
            assert_eq!(term.due, due, "once it is in the window, it stays");
        }
        let mut late = term.clone();
        late.follow((at(20), at(30)), 0);
        assert_eq!(late.due, at(20), "a window ends before its end");
        // It has to revoke it.
        term.follow((at(1), at(2)), u32::MAX);
        assert!(term.is_due(at(2)) && !term.is_due(at(1)));
        term.follow((at(5), at(5)), 7);
        assert_eq!(term.due, at(5));
    }

    #[test]
    fn an_authority_is_not_asked_again_before_it_said() {
        let mut term = Term::lasting(at(10), at(40), None).unwrap();
        assert!(!term.is_told_at(at(0)));
        term.asked = Some(at(12));
        assert!(term.is_told_at(at(11)) && !term.is_told_at(at(12)));
        assert!(!term.is_told_at(at(13)));
    }
}
