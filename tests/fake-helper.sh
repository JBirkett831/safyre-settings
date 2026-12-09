#!/bin/bash
# Stand-in for polkit-agent-helper-1, used by the helper-session tests.
# argv[1] = user, stdin line 1 = cookie, then answers, one per line.
# Records "user", "cookie" and "answer" lines to $FAKE_OUT.
user="$1"
IFS= read -r cookie
printf 'user=%s\ncookie=%s\n' "$user" "$cookie" >> "$FAKE_OUT"
if [ "$FAKE_MODE" = "die" ]; then
    exit 1
fi
printf 'PAM_PROMPT_ECHO_OFF Password: \n'
IFS= read -r answer || exit 1
printf 'answer=%s\n' "$answer" >> "$FAKE_OUT"
if [ "$answer" = "pä ss word" ]; then
    printf 'SUCCESS\n'
else
    printf 'FAILURE\n'
fi
