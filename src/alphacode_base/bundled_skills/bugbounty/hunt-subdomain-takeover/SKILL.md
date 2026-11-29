---
name: hunt-subdomain-takeover
description: Subdomain takeover — dangling CNAME detection, platform-specific claims, mass automation, escalation to XSS/ATO.
---

# SUBDOMAIN TAKEOVER

## Overview
DNS CNAME points to external service nobody claimed. Register it, serve content on their subdomain.

## Complete Flow
```
1. Enumerate subdomains → extract CNAMEs
2. Check if referenced resource exists (dangling CNAME)
3. Claim the resource on the platform
4. Deploy content (XSS, phishing)
5. Report with impact (XSS, ATO)
```

## Real Bounty Examples
- **HackerOne #1709887** — GitHub Pages, $500. `docs.target.com` CNAME to `target.github.io`. Repo deleted, claimed it, XSS on target.com origin.
- **HackerOne #1524161** — S3 bucket, $750. `assets.target.com` CNAME to `target-assets.s3.amazonaws.com`. Bucket unclaimed, registered, served phishing.
- **HackerOne #1289729** — Heroku, $300. `api.target.com` CNAME to `target-api.herokuapp.com`. App deleted, recreated, cookie-stealing JS.
- **Bugcrowd #555512** — Shopify, $1,000. `shop.target.com` CNAME to `target.myshopify.com`. Store unclaimed, created with fake checkout.

## Detection

### CNAME Extraction
```bash
dnsx -l subs.txt -cname -resp -o cnames.txt
# Or massdns
cat subs.txt | massdns -r resolvers.txt -t CNAME -o S -w cnames_raw.txt
grep -oP 'CNAME\s+\K[^\s]+' cnames_raw.txt | sort -u > dangling.txt
```

### Dangling Check
```bash
httpx -l subs.txt -sc -cl -title -o http_results.txt
# Manual
curl -sI "https://sub.target.com" | head -5
# 000/502/503/404 = likely dangling
```

### Platform Fingerprinting
```
github.io         → GitHub Pages      herokuapp.com     → Heroku
s3.amazonaws.com  → AWS S3            azurewebsites.net → Azure
shopify.com       → Shopify           fastly.net        → Fastly
netlify.app       → Netlify           vercel.app        → Vercel
firebaseapp.com   → Firebase          pages.dev         → Cloudflare Pages
pantheon.io       → Pantheon          onrender.com      → Render
railway.app       → Railway           ghost.io          → Ghost
```

## Platform-Specific Claims

### GitHub Pages
```bash
# Check: 404 = takeable
curl -s -o /dev/null -w "%{http_code}" "https://github.com/ORG/REPO-NAME"
# Create repo matching CNAME (abc.github.com → repo: abc)
echo '<h1>Hacked</h1>' > index.html
git init && git add . && git commit -m "xss"
git remote add origin git@github.com:USER/REPO-NAME.git
git push -u origin master
# Enable Pages in Settings → Source: main
```

### AWS S3
```bash
# Check: NoSuchBucket = takeable
aws s3 ls s3://BUCKET-NAME 2>&1
# Create + configure
aws s3 mb s3://BUCKET-NAME --region us-east-1
aws s3 website s3://BUCKET-NAME --index-document index.html
# Set public read policy, upload index.html
```

### Heroku
```bash
# Check: 404 = takeable
curl -s -o /dev/null -w "%{http_code}" "https://APP-NAME.herokuapp.com"
heroku create APP-NAME
# Deploy simple node app with XSS payload
git push heroku master
```

### Azure
```bash
# Check: 404 = takeable
az webapp create --resource-group myRG --plan myPlan --name APP-NAME
```

### Shopify
```bash
# Check: 404 = takeable
# Create partner account → store name = subdomain (shop.target.com → shop.myshopify.com)
```

### Fastly
```bash
# Check: "no such service" error
# Sign up → create service → add custom domain matching CNAME
```

## Mass Detection Script
```python
#!/usr/bin/env python3
import subprocess, json

VULN = ['github.io','s3.amazonaws.com','herokuapp.com','azurewebsites.net',
        'shopify.com','fastly.net','netlify.app','vercel.app','firebaseapp.com']

def check(sub):
    try:
        r = subprocess.run(['dig','CNAME',sub,'+short'], capture_output=True, text=True, timeout=5)
        cname = r.stdout.strip()
        if not cname: return None
        for svc in VULN:
            if svc in cname.lower():
                h = subprocess.run(['curl','-sI','-o','/dev/null','-w','%{http_code}',
                    f'https://{sub}'], capture_output=True, text=True, timeout=5)
                if h.stdout.strip() in ['000','404','502','503']:
                    return {'sub':sub,'cname':cname,'svc':svc,'vuln':True}
    except: pass

with open('subs.txt') as f:
    subs = [l.strip() for l in f if l.strip()]
results = [r for s in subs if (r:=check(s))]
for r in results: print(f"[VULN] {r['sub']} → {r['cname']}")
json.dump(results, open('takeover.json','w'), indent=2)
print(f"Found {len(results)} candidates")
```

## Escalation to ATO
```
XSS on Origin:
  Subdomain takeover + XSS → execute on target.com
  → Steal cookies → Account takeover
  → Steal CSRF tokens → Perform actions as victim

OAuth Abuse:
  Takeover as redirect_uri → intercept auth codes
  → Exchange for tokens → Full account access

Phishing:
  Serve realistic login page → victim enters credentials
  → Attacker captures → Account takeover

Session Fixation:
  Inject session token via XSS → victim uses fixed session
  → Attacker uses same session ID → Full access
```

## Reporting Template
```
Title: Subdomain Takeover on [sub.target.com]

Summary:
DNS CNAME for [sub.target.com] points to [service] but resource 
is unclaimed. I registered it and served arbitrary content on 
target.com origin.

Impact:
- XSS on target.com (same-origin policy applies)
- Cookie theft → ATO
- Phishing via realistic login page
- OAuth redirect_uri abuse

Steps to Reproduce:
1. Enumerate subdomains → CNAME to [service]
2. Verify unclaimed (404/502 response)
3. Claim on [platform]
4. Deploy content
5. Visit https://sub.target.com → see attacker content

Remediation:
- Remove unused CNAME records
- Delete orphaned resources
- Monitor DNS for dangling records
```

## Key Indicators
- CNAME to external service + HTTP 404/502/503 = takeover candidate
- Always check same-origin XSS impact
- Cookie theft = ATO escalation

## Dangling CNAME Taxonomy — Not All Dangles Are Equal

| Class | Shape | Claimability |
|---|---|---|
| Deleted resource | CNAME target existed, owner deleted it (repo/bucket/app gone) | Claimable if the name is re-registerable — the classic case |
| Never-claimed | DNS published before provisioning; resource never created | Claimable; often the softest target, check first |
| Typo / wrong name | CNAME points at a name that never existed on the platform | Claimable only if the platform lets you register that exact name |
| Renamed resource | Org renamed; old name freed, DNS not updated | Claimable under the old name |
| Hard-claim platforms | Target name is claimable only by the verified owner (custom-domain ownership checks, TXT verification) | NOT claimable — fingerprint says dangling, verification blocks you; do not report as takeover |
| NS delegation | Subdomain's NS records point to a third-party DNS provider zone that no longer exists | Re-register the zone at that provider — full DNS control of the subdomain, strictly worse than a CNAME claim |

Fingerprint before you touch anything: match the provider's **specific** unclaimed-response body/status (`NoSuchBucket`, GitHub Pages 404 page, "No such app" Heroku page, Azure's `404 Web Site not found`), not just "some 404". A generic 404 from a live, claimed resource is the top false positive in this class.

## NS-Delegation Takeovers

`dig NS sub.target.com` — if the delegation points at a DNS hoster (Route53 zone IDs, Cloudflare/DNSimple/DigitalOcean nameservers, a decommissioned internal DNS service) and the zone is gone, recreating the zone at that provider gives you **A/AAAA/CNAME/MX/TXT for the whole subdomain**: web content, mail (password-reset interception), and verification tokens. Check delegation separately from CNAMEs in every sweep — CNAME-only tooling misses it entirely. Same rule check applies before registering anything.

## Claim-Verification — Prove It Without Crossing the Line

**Rule check FIRST, before any registration:** read the program's policy on subdomain takeover explicitly. Programs differ — many allow claiming and serving a benign marker; some require reporting the dangling record unclaimed; some exclude takeover findings entirely. The policy decides which proof level below you may use. Violating it converts a valid finding into a rules breach.

1. **Proof level 0 (no claim):** dangling CNAME + provider fingerprint of the unclaimed state + the platform's name-availability signal (registration form/API says the name is free). Sufficient where policy forbids claiming; weaker — say so honestly in the report.
2. **Proof level 1 (claim + benign marker):** where policy allows, claim the resource and serve a static page containing only a unique researcher marker string (e.g. `takeover-proof-<random>`), no scripts, no forms, nothing resembling a login. Screenshot + `curl` transcript showing your marker served on their subdomain. This is the standard accepted proof.
3. **Never as "proof":** phishing replicas, credential forms, cookie-harvesting JS, registering the name and leaving it live after reporting, or claiming a subdomain that is actively receiving production traffic/users. Claim, prove, report, and **release or hand over the resource as the program directs**.
4. Timing trap: a name can be re-claimed by the real owner between your check and your report — re-verify the dangling state and fingerprint immediately before filing.

## Traps & False Positives

- **Wildcard DNS:** `*.target.com` resolves everything — a random nonsense subdomain also "works" and may also 404. Test a guaranteed-nonexistent name; if it behaves identically, your candidate may just be the wildcard, not a dangle. (A wildcard CNAME to an unclaimed resource is still real — but prove the *resource* is unclaimed, not the hostname.)
- **Internal-only hostnames:** CNAMEs pointing at decommissioned internal/VPN-only services look dangling from outside and are often out of scope or unclaimable by design. Check scope text for internal-infrastructure exclusions before investing.
- **Parked/CDN catch-alls:** some providers serve a generic landing page for any unclaimed name — fingerprint the body precisely; "a page loads" ≠ claimed, "a page loads" ≠ unclaimed.
- **Stale cache:** resolver caches hide both deletion and re-claim. Verify with direct authoritative queries (`dig @<auth ns>`) plus a second resolver before concluding either way.

## Impact That Actually Pays

A bare "I can serve HTML" claim under-rates the finding. Enumerate what **inherits trust in that host**:
- **Cookie scope:** parent-domain cookies (`Domain=.target.com`, especially session cookies without host-only flags) are sent to / readable from the taken subdomain → session theft without any XSS on the main app.
- **CORS trust:** APIs that allowlist `https://sub.target.com` (or a `*.target.com` pattern) as a credentialed origin now answer your origin with the victim's credentials.
- **OAuth/OIDC:** redirect-URI allowlists containing the subdomain (exact or wildcard) let you receive authorization codes/tokens by initiating a flow with the taken host as `redirect_uri`.
- **CSP / trusted-host lists, email (via NS/MX control), and password-reset mail** for the subdomain round out the escalation section — claim only the ones you actually verified apply.

## Reporting Checklist
[ ] CNAME/NS record quoted verbatim with `dig` output and timestamp [ ] provider fingerprint of the unclaimed state (exact error body/status) [ ] program policy on takeovers read and cited; proof level used matches it [ ] benign-marker proof only — no scripts, no forms, no phishing replica [ ] wildcard and stale-cache traps ruled out [ ] inherited-trust impact enumerated (cookies / CORS / OAuth redirect / mail) with each item verified [ ] resource released or held per program instructions after filing [ ] remediation: remove the dangling record or re-claim the resource, plus continuous DNS monitoring for orphaned records.
