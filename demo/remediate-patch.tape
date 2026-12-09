Output docs/gifs/remediate-patch.gif
Set Shell bash
Set FontSize 18
Set Width 1280
Set Height 720
Set Padding 20
Set Theme "Catppuccin Mocha"
Set TypingSpeed 35ms

Hide
Type "./demo/prepare.sh drifted" Enter
Wait+Screen@300s /DEMO_READY/
Type "source demo/env.sh" Enter
Type "clear" Enter
Show

Type `k8s-drift-guard remediate --mode patch; echo "exit code: $?"` Enter
Sleep 5s

Type "clear" Enter
Type "cat drift.patch" Enter
Sleep 6s

Type "git apply --check drift.patch && git apply drift.patch" Enter
Sleep 1s
Type "git diff --stat" Enter
Sleep 3s

Type "clear" Enter
Type `k8s-drift-guard scan --fail-on-drift; echo "exit code: $?"` Enter
Sleep 6s
