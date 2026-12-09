<h1 align="center">k8s-drift-guard</h1>

<p align="center">
  CLI and Kubernetes drift checker comparing live cluster state against Git manifests, reporting out-of-band changes and generating Git patches or pull requests.<br>
  It reads raw YAML manifests from a repository, fetches the matching objects from the cluster, reports every field that differs with a severity, and can write the live values back into the manifests as a patch or a branch.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-DEA584?logo=rust&logoColor=white" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Kubernetes-1.31%20%7C%201.32-326CE5?logo=kubernetes&logoColor=white" alt="Kubernetes 1.31 and 1.32">
  <img src="https://img.shields.io/badge/license-Apache--2.0-D22128" alt="Apache-2.0">
  <a href="https://github.com/0xBrdn/k8s-drift-guard/actions/workflows/ci.yml"><img src="https://github.com/0xBrdn/k8s-drift-guard/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
</p>

## Requirements and how to run

- Rust stable (pinned through `rust-toolchain.toml`)
- A kubeconfig whose user can `get` and `list` the scanned kinds (see [RBAC](#rbac))
- `git` in the `PATH` for `remediate`, and `gh` if you use `--open-pr`
- Docker and `kind` only if you want to run the end-to-end tests

Build:

```
cargo build --release
./target/release/k8s-drift-guard --help
```

Or install it in `~/.cargo/bin`:

```
cargo install --path .
```

To see a drift on a throwaway cluster:

```
kind create cluster --name drift-test

mkdir manifests
cat > manifests/app-config.yaml <<'EOF'
apiVersion: v1
kind: ConfigMap
metadata:
  name: app-config
  namespace: default
data:
  env: prod
EOF

kubectl apply -f manifests/
k8s-drift-guard scan --path manifests --fail-on-drift; echo $?   # 0

kubectl patch configmap app-config --type=merge -p '{"data":{"env":"drifted"}}'
k8s-drift-guard scan --path manifests --fail-on-drift; echo $?   # 2
```

Output of the second scan:

```
Scanned: 1 | Compliant: 0 | Drifts: 1
Severities: critical=0, high=0, medium=1, low=0

Drifts:
  [medium] ConfigMap/app-config (default) path=/data/env type=ModifiedField expected=prod actual=drifted
```

## Demo GIFs

**Scan and exit codes**

![Scan demo](docs/gifs/scan.gif)

**Output formats (text, json, markdown)**

![Output formats demo](docs/gifs/output-formats.gif)

**Remediation as a patch**

![Patch remediation demo](docs/gifs/remediate-patch.gif)

**Remediation as a branch**

![Branch remediation demo](docs/gifs/remediate-branch.gif)

## How it works

A scan runs these steps in order:

1. **Load.** Recursive discovery of `*.yaml` and `*.yml` under `--path`. Hidden files and directories, `kustomization.yaml` and `.driftguard.yaml` are skipped. Multi-document files (`---`) are split and `kind: List` is flattened. Documents without `apiVersion` or `kind` are skipped with a warning. Two manifests with the same `Kind/Namespace/Name` abort the scan and the error names both files. `--path -` reads rendered manifests from stdin.
2. **Fetch.** API discovery runs once per scan and resolves any `(apiVersion, kind)`, CRDs included. Cluster-scoped kinds ignore the namespace. For namespaced kinds, `metadata.namespace` wins and `--namespace` is only the fallback. Requests run with a concurrency of 16 (`--concurrency`) and a 15 s timeout each. A `404`, or a kind unknown to the cluster, is reported as `MissingInCluster`. A `403` aborts the scan with an error naming the resource and the missing verb.
3. **Normalize.** Server-side noise is removed from both sides: `managedFields`, `uid`, `resourceVersion`, `generation`, `creationTimestamp`, `selfLink`, `status`, `ownerReferences`, and the `kubectl.kubernetes.io/last-applied-configuration` and `deployment.kubernetes.io/revision` annotations. Resource quantities are canonicalized (`500m` equals `0.5`, `1Gi` equals `1024Mi`), `intOrString` values compare across int and string, and Service `clusterIP`/`clusterIPs` and the `kubernetes` finalizer on Namespaces are dropped.
4. **Apply defaults.** For supported kinds, the built-in table of API server defaults (`terminationMessagePath`, `dnsPolicy`, `imagePullPolicy`, `strategy`, port `protocol`, ...) is applied to the Git manifest before the comparison, which is then strict in both directions. A field present only in the cluster is an `AddedField`. This is what catches `privileged: true` added through `kubectl patch`.
5. **Diff.** Recursive comparison producing one item per differing field, with an exact JSON Pointer path. Lists are matched by key, not by index, so a reordering is not a drift:

   | List | Match key |
   |---|---|
   | `containers`, `initContainers`, `ephemeralContainers`, `env`, `volumes`, `imagePullSecrets` | `name` |
   | `volumeMounts` | `mountPath` |
   | container `ports` | `containerPort` + `protocol` |
   | Service `ports` | `port` + `protocol` |
   | RBAC `rules`, `subjects` | unordered set |
   | any other list | ordered |

6. **Ignore.** Built-in rules, then the policy file. `/spec/replicas` of a `Deployment`, `StatefulSet` or `ReplicaSet` is ignored when a `HorizontalPodAutoscaler` (in Git or in the cluster) targets it.
7. **Rate.** Each item gets a severity from the policy, then the report is rendered.

Drift types: `MissingInCluster`, `ModifiedField`, `AddedField`, `RemovedField`.

### Supported kinds

Strict comparison with built-in defaults: `Namespace`, `ConfigMap`, `Secret`, `ServiceAccount`, `Service`, `Deployment`, `StatefulSet`, `DaemonSet`, `Job`, `CronJob`, `Ingress`, `NetworkPolicy`, `Role`, `ClusterRole`, `RoleBinding`, `ClusterRoleBinding`, `HorizontalPodAutoscaler`, `PersistentVolumeClaim`.

Any other kind, CRDs included, is compared in subset mode: only fields declared in Git are checked, and extra map keys on the live object are ignored. A warning is printed on stderr for each such kind.

## Commands

Global flags, accepted by both subcommands:

| Flag | Description |
|---|---|
| `--context <name>` | Kubeconfig context |
| `-n`, `--namespace <ns>` | Fallback namespace for manifests without `metadata.namespace` |
| `-v`, `-vv` | Log verbosity on stderr (`info`, `debug`). `RUST_LOG` overrides it |

Reports go to stdout, logs to stderr.

### scan

Compares `--path` against the cluster and prints a report.

| Flag | Default | Description |
|---|---|---|
| `--path <dir\|->` | `.` | Manifests directory, or `-` for stdin |
| `--output <text\|json\|markdown>` | `text` | Report format |
| `--config <file>` | `<path>/.driftguard.yaml` if present | Policy file |
| `--min-severity <low\|medium\|high\|critical>` | `low` | Hides items below the level and sets the failure threshold |
| `--fail-on-drift` | off | Exit with code 2 if any item remains after filtering |
| `--detect-unmanaged` | off | Also list live resources absent from Git. Requires `--namespace` |
| `--concurrency <n>` | `16` | Maximum concurrent API requests |

Rendered manifests from Helm or Kustomize can be scanned through stdin:

```
helm template my-release ./chart | k8s-drift-guard scan --path - --namespace prod --fail-on-drift
```

Stdin input is for `scan` only, `remediate` needs a directory in a Git repository.

**Unmanaged resources.** `--detect-unmanaged` lists `ConfigMap`, `Secret`, `ServiceAccount`, `Service`, `Deployment` and `Ingress` of the namespace that have no manifest in Git. Excluded: the `default` ServiceAccount, the `kube-root-ca.crt` ConfigMap, and Secrets of type `kubernetes.io/service-account-token` or `helm.sh/release.v1`.

### remediate

Writes the live values back into the manifests, so Git matches the cluster.

| Flag | Default | Description |
|---|---|---|
| `--path <dir>` | `.` | Manifests directory inside a Git repository |
| `--mode <patch\|branch>` | `patch` | Output mode |
| `--output-file <file>` | `drift.patch` | Patch mode: destination file |
| `--branch-name <name>` | `drift-remediation/YYYYMMDD-HHMM` (UTC) | Branch mode: branch to create |
| `--checkout` | off | Branch mode: stay on the new branch instead of going back |
| `--open-pr` | off | Branch mode: run `gh pr create` for the new branch |
| `--allow-reformat` | off | Allow rewriting a document when an in-place edit is not possible |

**Patch mode** writes a unified diff (`--- a/<file>` / `+++ b/<file>`) that `git apply` accepts:

```
k8s-drift-guard remediate --path manifests --mode patch
cd manifests && git apply --check ../drift.patch && git apply ../drift.patch
```

File paths in the patch are relative to `--path`, so `git apply` has to run from that directory. With `--path .` at the repository root there is nothing to adjust.

**Branch mode** refuses to run on a dirty working tree, creates the branch, applies the edits and makes a single commit whose body lists the synchronized resources. It then switches back to the original branch unless `--checkout` is set. Nothing is pushed unless `--open-pr` is passed.

```
k8s-drift-guard remediate --path manifests --mode branch --open-pr
```

Edits are made in place on the source text, so comments, quoting and indentation of the manifests are kept.

What gets remediated:

| Case | Behavior |
|---|---|
| Modified scalar value | Remediated |
| Added or removed map key | Remediated |
| Structural list change | Skipped, warning on stderr |
| `MissingInCluster` | Skipped, warning on stderr |
| Unmanaged resource | Skipped, no source manifest |
| `Secret` | Refused, the command fails with `no-secret-remediation` |

Exit code is 2 when at least one change was written, 0 when there is nothing to remediate.

## Policy file

Optional `.driftguard.yaml` in `--path`, or any file given with `--config`. It applies to `scan`. See [`examples/driftguard.yaml`](examples/driftguard.yaml).

```yaml
ignore_paths:
  - "/metadata/creationTimestamp"

ignore_paths_by_kind:
  Deployment:
    - "/spec/template/metadata/annotations/kubectl.kubernetes.io~1restartedAt"

severity_overrides:
  "/spec/template/spec/containers/*/image": high
  "/metadata/labels/*": low
```

Paths are JSON Pointers (`/` in a key is written `~1`). `*` matches exactly one segment. Without an override, severity comes from these rules, first match wins:

| Severity | Matches |
|---|---|
| `critical` | path contains `securityContext`, `hostNetwork`, `hostPID`, `hostIPC` or `hostPath`; `/rules` of a `Role` or `ClusterRole`; `/subjects` or `/roleRef` of a `RoleBinding` or `ClusterRoleBinding` |
| `high` | `/data` of a `Secret`; any `NetworkPolicy` field; any `/image` |
| `medium` | `/replicas`, `/env`, `/resources` |
| `low` | `/metadata/labels`, `/metadata/annotations` |
| `medium` | everything else |

## Output formats

**text** is the default: a summary, then one line per drift. Colors only when stdout is a TTY and `NO_COLOR` is unset.

**json** has a stable schema, versioned with `schema_version`:

```json
{
  "schema_version": 1,
  "summary": {
    "scanned_resources": 2,
    "compliant_resources": 0,
    "total_drifts": 2,
    "by_severity": { "critical": 1, "high": 1, "low": 0, "medium": 0 }
  },
  "drifts": [
    {
      "item": {
        "kind": "Deployment",
        "namespace": "prod",
        "name": "web",
        "path": "/spec/template/spec/containers/0/securityContext/privileged",
        "drift_type": "added_field",
        "expected": null,
        "actual": "true"
      },
      "severity": "critical"
    }
  ],
  "unmanaged": []
}
```

**markdown** is meant for a pull request comment: summary table, then one `diff` block per drift. The output is cut before 64.5 KB to stay under GitHub's comment limit, with a line stating how many items were omitted.

```diff
# [critical] Deployment/web (prod) path=/spec/template/spec/containers/0/securityContext/privileged (AddedField)
- expected: <none>
+ actual:   true
```

## Secrets

- Values of a `Secret` are replaced by `<redacted>` when the drift item is built, so no output format and no patch can contain them.
- `stringData` in Git is converted to base64 before the comparison, so it matches the `data` stored by the API server.
- `kubectl.kubernetes.io/last-applied-configuration` is dropped during normalization because it holds the full object, Secret values included.
- Remediation of a `Secret` is refused.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | No drift, or drift found without `--fail-on-drift` |
| `1` | Error: invalid manifest, duplicate resource, API error or `403`, dirty working tree, Git failure |
| `2` | `scan --fail-on-drift`: drift at or above `--min-severity`. `remediate`: changes were written |

## RBAC

[`examples/rbac-readonly.yaml`](examples/rbac-readonly.yaml) is a `ClusterRole` with `get` and `list` only, on the supported kinds. Bind it to the identity used by the scan:

```
kubectl apply -f examples/rbac-readonly.yaml
kubectl create clusterrolebinding k8s-drift-guard-readonly \
  --clusterrole=k8s-drift-guard-readonly --user=<user>
```

It includes `secrets`, since `Secret` manifests are compared. Remove that rule to leave Secrets out of the scope of the identity, the scan will then fail with a `403` on any Secret present in Git.

## CI usage

Fail a pipeline when something above `medium` drifted, and post the report:

```
k8s-drift-guard scan --path manifests --namespace prod \
  --min-severity high --fail-on-drift --output markdown > drift.md
```

The exit code is 2 on drift and 1 on a technical error, so the two cases can be told apart in a pipeline.

## Development

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Tests that need a cluster are marked `#[ignore]` and run against the active kubeconfig context:

```
kind create cluster --name drift-test --image kindest/node:v1.32.2
cargo test --test kind_e2e_test --test defaults_contract_test -- --ignored
```

| Test | Covers |
|---|---|
| `normalizer_test`, `diff_engine_test` | Normalization and diff scenarios on fixtures |
| `report_snapshot_test` | `insta` snapshots of the three report formats |
| `remediation_test` | Patch generation against expected patches in `tests/fixtures/patches/` |
| `defaults_contract_test` (ignored) | Applies a minimal manifest of every supported kind to a real cluster and expects zero drift. Guards the defaults table against Kubernetes changes |
| `kind_e2e_test` (ignored) | Clean scan, injected drifts, severities, Secret redaction, patch generation |

The CI workflow runs on every push to `main`:

- `lint-and-unit`: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`
- `history-style`: fails if a commit subject starts with a conventional prefix (`feat:`, `fix:`, ...)
- `audit`: `cargo audit`
- `e2e-kind`: builds the release binary and runs a drift scenario on `kindest/node:v1.31.4` and `v1.32.2`, then the ignored tests

Source layout:

```
src/
├── cli/      clap definitions and command wiring
├── git/      manifest discovery, YAML parsing with spans, patch and branch generation
├── k8s/      client, API discovery, live fetch, normalizer
├── diff/     diff engine, built-in defaults, merge keys, ignore rules, secret redaction
├── policy/   .driftguard.yaml and severity evaluation
└── report/   text, json and markdown renderers, exit codes
```

## License

Apache License 2.0, see [LICENSE](LICENSE).