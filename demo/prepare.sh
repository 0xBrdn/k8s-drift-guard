#!/usr/bin/env bash
# Usage: demo/prepare.sh [clean|drifted]
# Recreates the demo repository in /tmp/drift-demo and the "shop" namespace on a kind cluster.
set -euo pipefail

STATE="${1:-clean}"
CLUSTER="drift-demo"
DEMO_DIR="/tmp/drift-demo"

if ! kind get clusters 2>/dev/null | grep -qx "$CLUSTER"; then
  kind create cluster --name "$CLUSTER" --image kindest/node:v1.32.2
fi
kubectl config use-context "kind-$CLUSTER" >/dev/null

kubectl delete namespace shop --ignore-not-found --wait=true >/dev/null

rm -rf "$DEMO_DIR"
mkdir -p "$DEMO_DIR"
cat > "$DEMO_DIR/shop.yaml" <<'EOF'
apiVersion: v1
kind: Namespace
metadata:
  name: shop
---
apiVersion: v1
kind: ConfigMap
metadata:
  name: shop-config
  namespace: shop
data:
  LOG_LEVEL: info
  REGION: eu-west
---
apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
  namespace: shop
  labels:
    app: web
spec:
  # sized for weekday traffic
  replicas: 2
  selector:
    matchLabels:
      app: web
  template:
    metadata:
      labels:
        app: web
    spec:
      containers:
        - name: web
          image: nginx:1.27
          ports:
            - containerPort: 80
EOF

(
  cd "$DEMO_DIR"
  git init -q -b main
  git config user.name "Demo"
  git config user.email "demo@example.com"
)

kubectl apply -f "$DEMO_DIR/shop.yaml" >/dev/null
kubectl -n shop rollout status deploy/web --timeout=180s >/dev/null

(cd "$DEMO_DIR" && git add . && git commit -q -m "Add shop manifests")

if [ "$STATE" = "drifted" ]; then
  kubectl -n shop scale deploy/web --replicas=5 >/dev/null
  kubectl -n shop set image deploy/web web=nginx:1.28 >/dev/null
  kubectl -n shop patch configmap shop-config --type=merge -p '{"data":{"LOG_LEVEL":"debug"}}' >/dev/null
fi

echo DEMO_READY
