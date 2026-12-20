"""Check Ito's direct crate edges and the workspace's local package boundary.

Use the original package name even when Cargo exposes a dependency under an alias.
All declarations count, including inactive targets, optional, build and dev edges.
Check resolved package identities as well, including transitive Git and registry copies.
"""

import argparse
import json
import ntpath
import posixpath
import sys
from graphlib import CycleError, TopologicalSorter
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"), object_pairs_hook=unique_object)


def name(value):
    require(isinstance(value, str) and value and not any(c.isspace() for c in value),
            f"invalid name or package id: {value!r}")
    return value


def check_policy(policy):
    require(isinstance(policy, dict) and policy, "expected a nonempty policy object")
    for crate, deps in policy.items():
        name(crate)
        require(isinstance(deps, list), f"{crate}: expected a list")
        for dep in deps:
            require(name(dep) in policy, f"{crate}: unknown policy dependency {dep}")
        require(len(deps) == len(set(deps)), f"{crate}: duplicate dependency")
    try:
        TopologicalSorter(policy).prepare()
    except CycleError as error:
        raise ValueError("policy cycle: " + " -> ".join(error.args[1])) from error


def local_path(path, manifest=False):
    """Normalize lexical paths without opening the original checkout."""
    require(isinstance(path, str) and path, "missing local package path")
    fs = ntpath if ntpath.splitdrive(path)[0] else posixpath
    require(fs.isabs(path), f"expected absolute path: {path}")
    if manifest:
        require(fs.basename(path) == "Cargo.toml", f"unexpected manifest: {path}")
        path = fs.dirname(path)
    return fs.normpath(path)


def reserved(policy, crate):
    """Only workspace members can use a policy name or the Ito namespace."""
    normalized = crate.lower().replace("_", "-")
    return crate in policy or normalized in policy or normalized.startswith("ito-")


def check_resolution(policy, resolve, packages, members):
    """Check external package identities and edges back into the workspace."""
    require(isinstance(resolve, dict) and isinstance(resolve.get("nodes"), list),
            "expected cargo metadata --all-features (omit --no-deps)")
    for key, pkg in packages.items():
        if key not in members:
            require(pkg.get("source") is not None,
                    f"{pkg['name']}: local dependency outside workspace (possibly via [patch])")
            require(not reserved(policy, pkg["name"]),
                    f"{pkg['name']}: reserved package name outside workspace")

    seen = set()
    for node in resolve["nodes"]:
        require(isinstance(node, dict) and isinstance(node.get("deps"), list),
                "invalid Cargo resolution node")
        key = node.get("id")
        require(isinstance(key, str) and key in packages and key not in seen,
                f"unknown or duplicate resolved package: {key}")
        seen.add(key)
        if key in members:
            # Disabled optional registry dependencies can hide a local [patch].
            features, enabled = packages[key].get("features", {}), node.get("features", [])
            require(isinstance(features, dict) and isinstance(enabled, list),
                    f"{packages[key]['name']}: invalid features")
            missing = set(features).difference(enabled)
            require(not missing, f"{packages[key]['name']}: expected cargo metadata --all-features")
        for dep in node["deps"]:
            target = dep.get("pkg") if isinstance(dep, dict) else None
            require(isinstance(target, str) and target in packages,
                    f"unknown resolved dependency: {target}")
            # A registry dependency can itself resolve to a member via [patch].
            if key not in members and target in members:
                edge = f"{packages[key]['name']} -> {packages[target]['name']}"
                raise ValueError(f"{edge}: external package depends on workspace member")
    require(seen == packages.keys(), "incomplete Cargo resolution")


def check_metadata(policy, data):
    require(isinstance(data, dict) and type(data.get("version")) is int
            and data["version"] == 1, "expected cargo metadata --format-version 1")
    ids, packages = data.get("workspace_members"), data.get("packages")
    require(isinstance(ids, list) and ids and isinstance(packages, list),
            "missing workspace_members or packages")
    require(all(isinstance(i, str) and i for i in ids) and len(set(ids)) == len(ids),
            "invalid or duplicate workspace member id")
    by_id = {}
    for pkg in packages:
        require(isinstance(pkg, dict), "invalid package")
        key = pkg.get("id")
        require(isinstance(key, str) and key and key not in by_id, "invalid or duplicate package id")
        name(pkg.get("name"))
        by_id[key] = pkg

    # A workspace under development may implement only a subset of the policy.
    members = {}
    for key in ids:
        require(key in by_id, f"missing member package: {key}")
        pkg = by_id[key]
        crate = pkg["name"]
        require(crate in policy, f"unknown workspace member: {crate}")
        require(crate not in members, f"duplicate workspace member name: {crate}")
        require(pkg.get("source") is None, f"nonlocal member: {crate}")
        members[crate] = local_path(pkg.get("manifest_path"), manifest=True)

    edges = 0
    for key in ids:
        pkg = by_id[key]
        crate, deps = pkg["name"], pkg.get("dependencies")
        require(isinstance(deps, list), f"{crate}: missing dependencies array")
        for dep in deps:
            require(isinstance(dep, dict), f"{crate}: invalid dependency")
            target, alias = name(dep.get("name")), dep.get("rename")
            edge = f"{crate} -> {target}"
            if alias is not None and reserved(policy, name(alias)):
                require(alias.replace("_", "-") == target.replace("_", "-"),
                        f"{edge}: shadows reserved alias {alias}")
            if not reserved(policy, target):
                # Optional path declarations may be absent from the resolved graph.
                require(dep.get("source") is not None and not dep.get("path"),
                        f"{edge}: local dependency outside workspace")
                continue
            require(target in policy, f"{edge}: unknown internal dependency")
            # A dev dependency may enable features on the same local package.
            # It adds no cross-crate edge, but must still match the member path.
            self_dev = target == crate and dep.get("kind") == "dev"
            require(self_dev or target in policy[crate], f"{edge}: forbidden dependency")
            require(target in members, f"{edge}: internal dependency outside workspace")
            require(dep.get("source") is None and dep.get("path"),
                    f"{edge}: internal dependency must use a workspace path")
            require(local_path(dep["path"]) == members[target], f"{edge}: wrong package path")
            edges += 1
    check_resolution(policy, data.get("resolve"), by_id, set(ids))
    return len(members), edges


def self_test():
    policy = {"ito-domain": [], "ito-engine": ["ito-domain"]}
    d = {"name": "ito-domain", "path": "/src/domain", "source": None}
    e = {"name": "ito-engine", "path": "/src/engine", "source": None}

    def metadata(forward, reverse=()):
        packages = [
            {"id": "a", "name": "ito-engine", "manifest_path": "/src/engine/Cargo.toml",
             "dependencies": list(forward)},
            {"id": "b", "name": "ito-domain", "manifest_path": "/src/domain/Cargo.toml",
             "dependencies": list(reverse)},
        ]
        nodes = [{"id": "a", "deps": [{"pkg": "b"}]}, {"id": "b", "deps": []}]
        return {"version": 1, "workspace_members": ["a", "b"], "packages": packages,
                "resolve": {"nodes": nodes}}

    check_policy(policy)
    good = metadata([dict(d, rename="model", optional=True)])
    require(check_metadata(policy, good) == (2, 1), "valid metadata rejected")
    subset = dict(good, workspace_members=["b"], packages=good["packages"][1:],
                  resolve={"nodes": [{"id": "b", "deps": []}]})
    require(check_metadata(policy, subset) == (1, 0), "subset rejected")
    invalid = [
        ({"x": ["y"]}, None, "unknown policy"),
        ({"x": ["y"], "y": ["x"]}, None, "cycle"),
        (policy, {}, "format-version"),
        (policy, dict(good, packages=[]), "missing member"),
        ({"ito-engine": []}, good, "unknown workspace"),
        (policy, metadata([], [e]), "forbidden"),
        (policy, metadata([], [dict(e, rename="helper", optional=True, target="cfg(unix)")]), "forbidden"),
        (policy, metadata([], [dict(e, kind="dev")]), "forbidden"),
        (policy, metadata([], [dict(e, kind="build")]), "forbidden"),
        (policy, metadata([e]), "forbidden"),
        (policy, metadata([dict(e, kind="build")]), "forbidden"),
        (policy, metadata([dict(e, kind="dev", path="/other/engine")]), "wrong package path"),
        (policy, metadata([dict(e, kind="dev", rename="ito_domain")]), "shadows"),
        (policy, metadata([{"name": "ito-unknown"}]), "unknown internal"),
        (policy, metadata([dict(d, source="registry+example")]), "workspace path"),
        (policy, metadata([dict(d, path="/other/domain")]), "wrong package path"),
        (policy, metadata([{"name": "serde", "rename": "ito_domain"}]), "shadows"),
        (policy, dict(good, resolve={"nodes": []}), "incomplete Cargo resolution"),
    ]
    for rules, data, expected in invalid:
        try:
            check_policy(rules)
            if data is not None:
                check_metadata(rules, data)
        except ValueError as error:
            require(expected in str(error), f"expected {expected}, got {error}")
        else:
            raise ValueError(f"did not reject: {expected}")
    print(f"PASS: {len(invalid) + 2} synthetic architecture tests")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--metadata", type=Path, help="cargo metadata --format-version 1 --all-features JSON")
    mode.add_argument("--self-test", action="store_true", help="run synthetic tests only")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    policy = read_json(Path(__file__).with_name("architecture.json"))
    check_policy(policy)
    print(f"PASS: policy ({len(policy)} crates, {sum(map(len, policy.values()))} allowed edges)")
    if args.metadata:
        count, edges = check_metadata(policy, read_json(args.metadata))
        print(f"PASS: workspace ({count} members, {edges} internal declarations)")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError) as error:
        sys.exit(f"FAIL: {error}")
