Output docs/gifs/remediate-branch.gif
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

Type "git status --short; git branch" Enter
Sleep 2s

Type `k8s-drift-guard remediate --mode branch; echo "exit code: $?"` Enter
Sleep 5s

Type "clear" Enter
Type "git branch" Enter
Sleep 2s
Type "git show --stat --format=%B $(git branch --format='%(refname:short)' | grep drift-remediation)" Enter
Sleep 8s
