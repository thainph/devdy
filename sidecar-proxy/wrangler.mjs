// Devdy wrangler shim — see shim.mjs. Named exactly `wrangler` so it intercepts
// Cloudflare wrangler calls when this directory is prepended to the sidecar PATH;
// the Devdy-managed wrangler then runs with a broker-issued token (or the
// sentinel) and a filtered `.env` (wrangler-shim.mjs).
import { run } from './shim.mjs'

run('wrangler')
