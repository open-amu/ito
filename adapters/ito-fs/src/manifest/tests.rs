//! The extra collision check must never change a key already on disk.

use ito_ports::files::{FileIdentity, FileKind};

use super::*;

fn target(path: &str) -> Target {
    Target {
        path: path.into(),
        kind: FileKind::Payload,
    }
}

#[test]
fn new_names_collide_after_full_case_mapping_and_at_component_boundaries() {
    for (left, right) in [
        ("ς", "σ"),
        ("ſ", "s"),
        ("µ", "μ"),
        ("ı", "i"),
        ("ß", "ss"),
        ("DIR/ß", "dir/ss/leaf"),
        ("É/µ", "e\u{301}/μ"),
    ] {
        assert_eq!(
            preflight(&[target(left), target(right)]),
            Err(StoreFailure::InvalidPlan)
        );
    }
    assert_eq!(
        preflight(&[target("ß"), target("ss2"), target("file~1")]).expect("distinct files"),
        ["ß", "ss2", "file~1"]
    );
}

#[test]
fn device_zero_is_refused_only_on_new_admissions() {
    for name in ["CoM0", "dir/lpt0.txt", "COM0 .dat/file"] {
        assert_eq!(preflight(&[target(name)]), Err(StoreFailure::Unauthorized));
    }
    assert!(preflight(&[target("com00"), target("lpt0extra")]).is_ok());
}

#[test]
fn stored_manifests_keep_the_original_rules_and_keys() {
    let token = |n| FileIdentity::new(n).expect("nonzero");
    let manifest = Manifest {
        root: token(1),
        container: token(2),
        artifacts: ["COM0", "ß", "ss", "ς", "σ"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| Artifact {
                target: target(name),
                key: key(name),
                identity: token(index as u128 + 3),
            })
            .collect(),
    };
    assert_eq!(validate(&manifest), Ok(()));
}
