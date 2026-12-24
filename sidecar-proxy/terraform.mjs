// Devdy terraform shim — see shim.mjs. Named exactly `terraform` so it
// intercepts Terraform calls when this directory is prepended to the sidecar
// PATH; the AWS provider then reads the shim-written AWS config (keys in env for
// one account, a credential_process helper per profile for several).
import { run } from './shim.mjs'

run('terraform')
