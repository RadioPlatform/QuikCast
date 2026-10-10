import { H1, H2, H3, Text, Stack, Row, Grid, Stat, Table, Divider, Button, useState, useHostTheme } from "cursor/canvas";

const findings = [
  {severity: "Medium", title: "Public traffic blocks administrative admission", location: "src/server.rs:196–215, 293–299", evidence: "Four incomplete public headers occupied all four test handshake permits. Admin health changed from HTTP 200 to connection reset, then recovered to 200 after those sockets closed.", impact: "Unauthenticated clients that reach the public listener can block health checks, management and HLS producer requests through shared quotas. Replenishing connections can sustain the pressure.", fix: "Reserve bounded administrative connection and handshake capacity. Verify control requests remain admitted while public quotas are full."},
  {severity: "Medium", title: "Failed logins deny legitimate operator logins", location: "src/ui.rs:355–364", evidence: "Five invalid logins returned 401. The next login with correct credentials returned 429; it succeeded with 204 after the one-second window reset.", impact: "The global counter is shared by all operators. A client with access to the login route can consume each window. Existing sessions remain usable.", fix: "Apply bounded per-client attempt limits using validated client identity, alongside a separate global resource ceiling."},
  {severity: "Low", title: "One-character operator passwords are accepted", location: "src/ui.rs:74–78", evidence: "A disposable private UI password file containing x passed validation and authenticated with HTTP 204.", impact: "Weak configured passwords put disconnect, relay and drain privileges at risk. This is a configuration-hardening gap; strong passwords are not bypassed.", fix: "Enforce an appropriate human-password minimum and reject obvious weak choices; retain byte ceilings and secret-file protection."},
];

export default function SecurityAudit() {
  const theme = useHostTheme();
  const [selected, setSelected] = useState(0);
  const finding = findings[selected];
  return <Stack gap={20} style={{padding: 24, maxWidth: 1100, color: theme.text.primary, background: theme.bg.editor}}>
    <H1>Quikcast security audit — fixes verified</H1>
    <Text tone="secondary">10 October 2026 · Initial audit at base 7e7685f · Remediation in the local working tree, not deployed</Text>
    <Grid columns={3} gap={20}>
      <Stat value="3" label="Application findings fixed" tone="success" />
      <Stat value="0" label="Remaining RustSec advisory matches" />
      <Stat value="265" label="Rust tests passed" />
    </Grid>
    <Text>No critical or high-severity exploit was established within this review. Production deployment and proxy configuration were not tested.</Text>
    <Text>Admin admission has a separate 32-connection/16-handshake reserve. Login throttling is per validated client IP with bounded tracking and 32 concurrent body permits. Passwords require 15 characters excluding whitespace padding and reject selected weak values. Hickory is upgraded to 0.26.3.</Text>
    <H2>Original reproduced findings — now fixed</H2>
    <Row gap={8} wrap>{findings.map((f, i) => <Button key={f.title} variant={i === selected ? "primary" : "secondary"} onClick={() => setSelected(i)}>{i + 1}. {f.severity}</Button>)}</Row>
    <Stack gap={10} style={{padding: 16, background: theme.fill.quaternary}}>
      <H3>{finding.title}</H3>
      <Text tone="tertiary" size="small">{finding.location}</Text>
      <Text><strong>Evidence: </strong>{finding.evidence}</Text>
      <Text><strong>Impact: </strong>{finding.impact}</Text>
      <Text><strong>Recommended fix: </strong>{finding.fix}</Text>
    </Stack>
    <Divider />
    <H2>Original dependency scan and reachability</H2>
    <Table headers={["Check", "Result", "Application assessment"]} rows={[
      ["npm locked UI graph", "0 known advisories", "144 total dependencies reported by npm"],
      ["RUSTSEC-2026-0118 · hickory-proto 0.25.2", "DNSSEC NSEC3 validation loop", "Required DNSSEC features are disabled in the current Cargo feature graph"],
      ["RUSTSEC-2026-0119 · hickory-proto 0.25.2", "Quadratic name compression during encoding", "Reachable attacker-controlled large-record encoding path not established; upgrade to a resolver release incorporating hickory-proto 0.26.1 or later"],
    ]} />
    <Text tone="secondary" size="small">The table records the pre-fix scan. The final scan of Hickory 0.26.3 has zero matches and no warnings. Source: npm audit and cargo-audit 0.22.2 on 10 October 2026; RustSec commit 7eebec69c352c7191b1f13eb95dd510eeca5d1de, updated 9 October 2026.</Text>
    <Grid columns="2fr 1fr" gap={24}>
      <Stack gap={10}>
        <H2>Controls reviewed</H2>
        <Text>Bounded and defensive HTTP parsing; constant-time credentials; scoped HMAC listener URLs; proxy identity and ACLs; bounded media and uploads; outbound TLS; session entropy and expiry; Secure/HttpOnly/SameSite cookies; CSRF and CSP; safe UI rendering; credential rotation and management redaction.</Text>
        <Text>Fallback uses the requested mount's policy by documented design. Public status is intentionally unauthenticated with a mount allowlist. Avoid exposing private content through public fallback aliases.</Text>
      </Stack>
      <Stack gap={10}>
        <H2>Validation</H2>
        <Text>Full locked Rust suite: 265 passing tests. All nine UI integration tests and 14 JavaScript checks pass. Clippy passes with warnings denied.</Text>
        <Text tone="secondary">No production probes or deployment. Clients sharing a NAT share a login quota; distributed IP churn remains a limitation.</Text>
      </Stack>
    </Grid>
    <Text tone="secondary" size="small">Detailed report, historical evidence, final clean RustSec scan and original disposable reproduction script are in docs/security-audit-2026-10-10.*. Existing weak UI passwords must be replaced before restart; failed reloads retain active credentials.</Text>
  </Stack>;
}
