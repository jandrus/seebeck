# The command line in the README. Needs vhs:
#   scripts/demo/demo.py vhs scripts/demo/cli.tape
Output docs/media/cli.gif
Set Shell bash
Set FontFamily "JetBrainsMono Nerd Font Mono, JetBrains Mono"
Set FontSize 18
Set Width 1340
Set Height 330
Set Padding 24
Set LineHeight 1.0
Set Framerate 12
Set TypingSpeed 45ms
Set Theme { "background": "#0f1115", "foreground": "#9aa0a6", "yellow": "#e08a1e", "brightYellow": "#e08a1e", "cursor": "#d0d4d8" }
Hide
Type `PS1='\[\e[33m\]❱\[\e[0m\] '; clear`
Enter
Sleep 500ms
Show
Sleep 800ms
Type "seebeck status"
Enter
Sleep 3500ms
Type "seebeck check; echo exit code $?"
Enter
Sleep 2s
Type "# A few minutes later, a fan on atlas stops and a disk fills up."
Sleep 1200ms
Hide
Enter
Type `for e in gpu_hot disk_full; do curl -s "http://127.0.0.1:$((${SEEBECK_DEMO_PORT:-8099} + 1))/$e"; done; until [ "$(seebeck alerts | grep -c critical)" = 2 ]; do sleep 1; done; clear`
Enter
Wait+Line@60s /^❱\s*$/
Show
Type "seebeck check; echo exit code $?"
Enter
Sleep 2200ms
Type "seebeck alerts"
Enter
Sleep 3s
Type "seebeck history forge --metric disk_used_pct --disk / --window 1h"
Enter
Sleep 4s
