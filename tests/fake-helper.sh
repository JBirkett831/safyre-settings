#!/bin/bash
# Stand-in for polkit-agent-helper-1, used by the helper-session tests.
# argv[1] = user, stdin line 1 = cookie, then answers, one per line.
# Records "user", "cookie" and "answer" lines to $FAKE_OUT.
# FAKE_MODE: ok (default), die, locked (error message then failure),
# echo-on (a visible question), two-asks (a second hidden question),
# hang (asks, then never finishes).
user="$1"
IFS= read -r cookie
printf 'user=%s\ncookie=%s\n' "$user" "$cookie" >> "$FAKE_OUT"
case "$FAKE_MODE" in
die) exit 1 ;;
echo-on) printf 'PAM_PROMPT_ECHO_ON Code: \n' ;;
*) printf 'PAM_PROMPT_ECHO_OFF Password: \n' ;;
esac
IFS= read -r answer || exit 1
printf 'answer=%s\n' "$answer" >> "$FAKE_OUT"
case "$FAKE_MODE" in
hang) exec sleep 600 ;;
two-asks)
    printf 'PAM_PROMPT_ECHO_OFF New password: \n'
    IFS= read -r answer || exit 1
    printf 'answer=%s\n' "$answer" >> "$FAKE_OUT"
    ;;
locked)
    printf 'PAM_ERROR_MSG Account locked\n'
    printf 'FAILURE\n'
    exit 0
    ;;
esac
if [ "$answer" = "pä ss word" ]; then
    printf 'SUCCESS\n'
else
    printf 'FAILURE\n'
fi
