---
name: hunt-apikey-leak
description: API key/secret detection — JS bundles, source code, config files, error messages, backup files. Must demonstrate sensitive capability impact.
---

# API KEY LEAK HUNTING — 3 BULLETS MAX

**Core:** Exposed keys are only vulnerabilities if they provide sensitive capability.

## DETECTION
```bash
# JS bundles
katana -u target.com -d 3 -jc | grep "\.js$" | xargs -I{} curl -s {} | grep -oiE "(api[_-]?key|secret|token|password|authorization|bearer|oauth|jwt|private[_-]?key)['\"]?\s*[:=]\s*['\"][^'\"]+['\"]"
# Config files
for f in .env config.yml config.json docker-compose.yml .git/config .htaccess web.config; do
  curl -s "https://target.com/$f" | head -5
done
# Source code leaks
curl -s "https://target.com/.git/HEAD"  # Git repo exposed
curl -s "https://target.com/.env" | grep -iE "key|secret|token|password"
# Error messages
curl -s "https://target.com/api/error" | grep -iE "key|token|secret|password"
# Backup files
for f in backup.zip source.zip db.sql database.sql dump.sql; do
  code=$(curl -s -o /dev/null -w "%{http_code}" "https://target.com/$f")
  [ "$code" != "404" ] && echo "[+] $f → $code"
done
```

## IMPACT ASSESSMENT
```
AWS key → test: aws sts get-caller-identity → Critical if admin
Stripe key → test: create $0.10 charge → Critical if production
SendGrid key → test: send email → High
GitHub token → test: list repos → High if private repos
Database URL → connect to DB → Critical
JWT secret → forge tokens → Critical
OAuth client_secret → impersonate app → High
```

## CHAINS
```
API key → cloud access → infrastructure compromise → Critical
OAuth secret → impersonate app → ATO → Critical
JWT secret → forge admin tokens → Critical
Database URL → mass data exfil → Critical
```

## WHERE KEYS HIDE

- **JS bundles and source maps**: grep shipped assets for key-shaped
  strings (`AKIA`, `sk_live`, `ghp_`, `xox`, `AIza`, JWT-shaped blobs);
  source maps hand you the original source the key was pasted into.
- **Mobile apps**: APK/IPA strings, `google-services.json`,
  `GoogleService-Info.plist`, embedded config plists — decompile only
  the operator's copy of a public app, within program rules.
- **Git history**: the key was "removed" in a later commit — history
  still serves it. TruffleHog/gitleaks over full history, not HEAD.
- **Error surfaces**: stack traces and debug pages echoing env, CI logs
  linked from public repos, Postman collections, public gists, support
  attachments, Wayback copies of config files (`.env`, `config.json`)
  that are 404 today.
- **Referer leakage**: keys in URLs (analytics, map tiles, signed links)
  leak to every third-party origin the page loads.

## IDENTIFY BEFORE YOU TOUCH

Classify the key before any validation call: provider (AWS, Stripe,
GitHub, Slack, SendGrid, cloud service accounts), type (publishable vs
secret — Stripe `pk_` is public by design; `sk_` is not), and likely
scope. **Public-by-design keys are not findings**: Firebase API keys,
Google Maps keys, and publishable keys ship in clients intentionally.
They become findings only when the *restrictions* are missing — a Maps
key with no referer/API restriction usable for paid APIs from your own
test page, a Firebase key whose database rules allow unauthenticated
read/write (prove with your own canary document, delete it after).

## VALIDATION DISCIPLINE

One minimum-privilege proof call, nothing more:

- Read-only identity endpoints only (`sts:GetCallerIdentity`, `/v1/me`,
  token info/introspection). Never list real resources, never read data,
  never make a write, never test "what else it can do" against the live
  account.
- For cloud keys, the identity call *is* the impact proof: account id +
  principal name in the report, redacted in screenshots beyond the last
  few characters.
- If no safe validation endpoint exists, report the exposure with the
  key's location and type and say validation was deliberately not
  attempted — triagers accept this; they do not accept exploration.
- Never use a leaked key from a *different* program's scope, and never
  retain keys after the report: delete local copies, say so in the
  report.

## IMPACT FRAMING AND REMEDIATION NOTES

Impact scales with scope: a read-only analytics key is low; a cloud root
or CI token is critical because it mints everything else. Strong reports
add the remediation the maintainer actually needs: revoke/rotate (history
means the key is burned even if deleted from HEAD), move to a secrets
manager / short-lived OIDC credentials, add server-side restrictions,
and add secret-scanning to CI so the class dies permanently.

## FALSE-POSITIVE TRAPS

- Example/placeholder keys from docs and tutorials (`AKIAIOSFODNN7EXAMPLE`
  is AWS's own documentation example).
- Test/sandbox keys (`sk_test`, staging projects) — check the environment
  the key authenticates to before claiming production impact.
- Keys belonging to the *user's own browser extensions* in captured
  traffic, not the target's assets.

## REPORTING CHECKLIST

- [ ] Exact location (URL/file/commit) and how the key was found
- [ ] Provider, type, and environment (prod vs test) established
- [ ] At most one read-only identity validation call, request/response kept
- [ ] Public-by-design keys claimed only via missing restrictions, proven safely
- [ ] Key redacted in the report except trailing characters needed to identify it
- [ ] Rotation + history-purge remediation included; local copies deleted
