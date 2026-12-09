Output docs/gifs/scan.gif
Set Shell bash
Set FontSize 18
Set Width 1280
Set Height 720
Set Padding 20
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms

Hide
Type "./demo/prepare.sh clean" Enter
Wait+Screen@300s /DEMO_READY/
Type "source demo/env.sh" Enter
Type "clear" Enter
Show

Type `k8s-drift-guard scan --fail-on-drift; echo "exit code: $?"` Enter
Sleep 4s

Type "kubectl -n shop scale deploy/web --replicas=5" Enter
Sleep 1500ms
Type `kubectl -n shop patch deploy web --type=json -p '[{"op":"add","path":"/spec/template/spec/containers/0/securityContext","value":{"privileged":true}}]'` Enter
Sleep 2s

Type "clear" Enter
Type `k8s-drift-guard scan --fail-on-drift; echo "exit code: $?"` Enter
Sleep 7s
