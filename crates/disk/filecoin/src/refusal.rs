//! Why the contracts refuse what they are asked, in words.

use crate::signing::{hex, keccak};

/// What stands before the error of a contract in what a provider passes on.
const REVERTED: &str = "revert reason=[";

/// The errors that whoever pays can do something about.
const KNOWN: [(&str, &str); 6] = [
    (
        "InsufficientLockupFunds(address,uint256,uint256)",
        "too little money is laid aside to pay for it",
    ),
    (
        "OperatorNotApproved(address,address)",
        "the account does not let the service take payments",
    ),
    (
        "InsufficientRateAllowance(address,address,uint256,uint256,uint256)",
        "the account does not let the service take as much at a time",
    ),
    (
        "InsufficientLockupAllowance(address,address,uint256,uint256,uint256)",
        "the account does not let the service lay aside as much",
    ),
    (
        "InvalidSignature(address,address)",
        "the key may not do this for the account, or no longer",
    ),
    (
        "ClientDataSetAlreadyRegistered(uint256)",
        "this was asked for before",
    ),
];

/// Why the contracts refused, if `said`, by a provider, tells one of the
/// errors that are known.
pub(crate) fn why(said: &str) -> Option<&'static str> {
    let (_, error) = said.split_once(REVERTED)?;
    let known = |(name, _): &&(&str, _)| {
        let selector = keccak(&[name.as_bytes()]);
        let selector = selector.get(..4).map(hex);
        selector.is_some_and(|selector| error.starts_with(&selector))
    };
    KNOWN.iter().find(known).map(|(_, why)| *why)
}

#[cfg(test)]
mod tests {
    use super::why;

    /// As providers on Calibration said it, in December 2026.
    #[test]
    fn an_error_is_told_by_its_first_bytes() {
        let said = |error: &str| {
            format!("chain: message execution failed (exit=[33], revert reason=[{error}], vm")
        };
        let money = "0xdae03403000000000000000000000000c57b3c3005017d5e4fc9f6af6bc0ca19";
        let why_money = why(&said(money)).unwrap();
        assert!(why_money.contains("money"), "{why_money}");
        let key = "0x42d750dc000000000000000000000000c57b3c3005017d5e4fc9f6af6bc0ca19";
        let why_key = why(&said(key)).unwrap();
        assert!(why_key.contains("key"), "{why_key}");
        for other in ["0x12345678", "", "Error(no)"] {
            assert_eq!(why(&said(other)), None);
        }
        assert_eq!(why("no space left"), None);
    }
}
