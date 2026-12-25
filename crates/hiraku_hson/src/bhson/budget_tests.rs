use super::{Limits, from_slice_with_limits, to_vec, to_vec_with_limits};
use std::collections::BTreeMap;

#[test]
fn configured_serde_budgets_reject_overflow_without_losing_exact_values() {
    let expected = BTreeMap::from([("values".to_owned(), vec![0_u64, u64::MAX, 9])]);
    let bytes = to_vec(&expected).expect("ordinary encoding");
    let limits = Limits {
        max_bytes: bytes.len(),
        max_depth: 2,
        max_values: 5,
    };
    let bounded = to_vec_with_limits(&expected, limits).expect("exact boundary encodes");
    for rejected in [
        Limits {
            max_bytes: bytes.len() - 1,
            ..limits
        },
        Limits {
            max_depth: 1,
            ..limits
        },
        Limits {
            max_values: 4,
            ..limits
        },
    ] {
        assert!(to_vec_with_limits(&expected, rejected).is_err());
        assert!(from_slice_with_limits::<BTreeMap<String, Vec<u64>>>(&bytes, rejected).is_err());
        let decoded = from_slice_with_limits::<BTreeMap<String, Vec<u64>>>(&bounded, limits)
            .expect("valid request after a rejected request");
        assert_eq!(decoded, expected);
    }
}

#[test]
fn untyped_recursive_schema_rejects_deep_wire_and_the_next_decode_succeeds() {
    let mut bytes = super::MAGIC.to_vec();
    bytes.extend_from_slice(&super::VERSION.to_le_bytes());
    for _ in 0..256 {
        bytes.extend_from_slice(&[7, 1]);
    }
    bytes.push(0);
    assert!(super::from_slice::<crate::hson::HsonValue>(&bytes).is_err());
    let expected = BTreeMap::from([("counter".to_owned(), 17_u64)]);
    let healthy = to_vec(&expected).unwrap();
    assert_eq!(
        super::from_slice::<BTreeMap<String, u64>>(&healthy).unwrap(),
        expected
    );
}
