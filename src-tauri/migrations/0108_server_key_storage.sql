-- Managed SSH private keys move into the Keychain (consolidated secret store) and
-- are never kept as files: `key_storage` says where a key-auth server's private
-- key lives ('keychain' | 'file' = the user's own key file at private_key_path),
-- `public_key` holds its public half (not a secret: the `.pub` IdentityFile a run
-- or a connection test points ssh at, and the fingerprint the UI shows).
-- Existing key files (Devdy-managed ones included) start as 'file'; the startup
-- migration moves the managed ones into the Keychain.
ALTER TABLE servers ADD COLUMN key_storage TEXT;
ALTER TABLE servers ADD COLUMN public_key TEXT;
UPDATE servers SET key_storage = 'file'
 WHERE auth_method = 'key' AND private_key_path IS NOT NULL AND private_key_path <> '';
