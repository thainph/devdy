// Devdy ssh askpass helper (ssh-transparent-connect pivot).
//
// ssh-add invokes this (via SSH_ASKPASS) to obtain a key's passphrase without a
// tty. The passphrase is passed ONLY through the DEVDY_ASKPASS_PASS environment
// variable of the ssh-add child process that `prepare_ssh_access` spawns — never
// on argv, never in a persistent file (SEC-301). We print it once on stdout and
// exit; if it is unset we print an empty line so ssh-add fails cleanly rather
// than hanging.
//
// ssh-add re-prompts after a wrong passphrase ("Bad passphrase, try again …")
// until it gets an empty answer. Answering the same stored value again would
// loop forever, so a re-prompt gets the empty line and ssh-add gives up.
const prompt = process.argv.slice(2).join(' ')
const retry = /bad passphrase/i.test(prompt)
process.stdout.write((retry ? '' : (process.env.DEVDY_ASKPASS_PASS ?? '')) + '\n')
