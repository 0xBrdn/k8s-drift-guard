Output docs/gifs/output-formats.gif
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

Type "k8s-drift-guard scan" Enter
Sleep 5s

Type "clear" Enter
Type "k8s-drift-guard scan --output json | jq '.summary'" Enter
Sleep 5s

Type "clear" Enter
Type "k8s-drift-guard scan --output markdown | head -20" Enter
Sleep 6s

Type "clear" Enter
Type "k8s-drift-guard scan --min-severity high" Enter
Sleep 5s
