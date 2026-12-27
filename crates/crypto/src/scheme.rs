//! The signature schemes that stand against a quantum computer, each as a
//! key uses it: what makes a scheme's keys, signs and checks. A
//! [`SigningKey`](crate::SigningKey) picks among them by its algorithm.

pub(crate) mod attempt;
pub(crate) mod hashed;
pub(crate) mod lattice;
