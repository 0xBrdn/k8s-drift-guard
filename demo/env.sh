# Source this file inside the recording shell, after prepare.sh.
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$REPO_ROOT/target/release:$PATH"
export GIT_PAGER=cat PAGER=cat
export PS1='\[\e[32m\]drift-demo\[\e[0m\] $ '
cd /tmp/drift-demo
