import {
  Check,
  EyeOff,
  Fingerprint,
  ImageOff,
  Lock,
  Radio,
  ShieldAlert,
  TriangleAlert,
  X,
} from 'lucide-react';
import type { Ctx } from '../layout';
import { Callout, Card, DataTable, Icon, Md, Out, PageHeader } from '../ui';

export function Security({ ctx }: { ctx: Ctx }) {
  const { site } = ctx;
  const name = site.identity.displayName;
  return (
    <div className="container">
      <PageHeader eyebrow="Privacy and security" title="What is protected, and what is not">
        <p>
          {name} is built so that the people and machines between you and your mail learn as little
          as possible, and so that its limits are stated as plainly as its strengths. This page
          summarizes the{' '}
          <Out href={site.repo('docs/architecture/ARCHITECTURE.md')}>binding architecture</Out> and
          the <Out href={site.repo('docs/security/threat-model.md')}>threat model</Out>.
        </p>
      </PageHeader>

      <Callout icon={TriangleAlert} tone="warning" title={`${name} is not end-to-end encrypted`}>
        <p>
          Your server necessarily handles your mail in plaintext, and so does your mail provider.{' '}
          {name} protects the copy on your machine and the connections it makes; it cannot protect
          mail at your provider or between other mail servers.
        </p>
      </Callout>

      <section className="section" aria-labelledby="at-rest">
        <h2 id="at-rest" className="section__title">
          Encryption at rest
        </h2>
        <p className="section__lede">
          The database (SQLCipher: AES-256 with per-page HMAC, including the search index) and the
          attachment store (AES-256-GCM, a separate key) are encrypted with random 256-bit keys kept
          in the macOS Keychain or in key files outside the data directory. Provider passwords and
          tokens live in the Keychain or an encrypted secret store, never in the database.
        </p>
        <div className="grid grid--2">
          <div className="verdict verdict--yes">
            <h3>
              <Icon icon={Check} size={18} />
              It protects
            </h3>
            <ul>
              <li>
                A copied disk, a backup or a stolen machine while the server is not running,
                provided the keys are not stored with the data.
              </li>
              <li>
                Your mail from anyone on the network path between your devices and your server, once
                you use HTTPS for remote access.
              </li>
              <li>
                Your server from other people on the same network: everything beyond signing in
                needs a session from one of your devices.
              </li>
            </ul>
          </div>
          <div className="verdict verdict--no">
            <h3>
              <Icon icon={X} size={18} />
              It does not protect
            </h3>
            <ul>
              <li>
                Against malware, a compromised dependency or an unrestricted local agent running as
                your user on the server machine: such code can read the same keys or talk to the
                running server.
              </li>
              <li>Mail stored at your provider, or mail in transit between other mail servers.</li>
              <li>
                Against a server you expose to the public internet. It is meant to be reached over a
                private network only.
              </li>
            </ul>
          </div>
        </div>
      </section>

      <section className="section" aria-labelledby="defences">
        <h2 id="defences" className="section__title">
          Defences in every request
        </h2>
        <div className="grid grid--2">
          <Card icon={Fingerprint} title="No default password, no takeover">
            <p>
              A new server writes a one-time setup code to its own console only. Further devices
              sign in with passkeys on registered HTTPS addresses, short-lived pairing codes or
              recovery codes. Sensitive changes need a recent sign-in.
            </p>
          </Card>
          <Card icon={Lock} title="The cookie alone never authenticates">
            <p>
              A session is an <code>HttpOnly</code>, <code>SameSite=Strict</code> cookie plus a
              per-session token sent on every request. Host, exact Origin, CSRF, rate and connection
              limits are checked on every listener. No CORS. Loopback and private networks are not
              trusted.
            </p>
          </Card>
          <Card icon={ImageOff} title="Mail content is hostile">
            <p>
              Two independent server-side sanitizer passes, a sandboxed frame without scripts and a{' '}
              <code>default-src &apos;none&apos;</code> policy, each tested on its own. Remote
              images load only on request; attachments download and are never opened automatically.
            </p>
          </Card>
          <Card icon={Radio} title="No telemetry">
            <p>
              The server talks only to the mail providers you configure. No analytics, no crash
              upload, no update checks. The full list:{' '}
              <Out href={site.repo('docs/security/network-destinations.md')}>
                network destinations
              </Out>
              .
            </p>
          </Card>
        </div>
      </section>

      <section className="section" aria-labelledby="pq">
        <h2 id="pq" className="section__title">
          Cryptography and post-quantum posture
        </h2>
        <p className="section__lede">
          Post-quantum or hybrid cryptography wherever the platform and the other side make it
          possible, and a plain statement where they do not. Only established libraries (AWS-LC
          through Rustls, SQLCipher, audited RustCrypto crates); no home-grown primitives. Provider
          connections prefer the hybrid <code>X25519MLKEM768</code> key exchange only when the
          provider supports it and fall back to classical key exchange otherwise; the interface
          shows which one each account uses. Certificate checks are always on, with no plaintext
          fallback.
        </p>
        <DataTable
          label="Cryptography and post-quantum status"
          headers={site.crypto.headers}
          rows={site.crypto.rows.map((row) => row.map((cell, i) => <Md key={i} nodes={cell} />))}
        />
        <p className="table-note">
          From the architecture document, which states the design. What is built today is tracked in{' '}
          <Out href={site.repo('docs/implementation-status.md')}>implementation status</Out>.
        </p>
      </section>

      <section className="section" aria-labelledby="limits">
        <h2 id="limits" className="section__title">
          Known limitations
        </h2>
        <ul className="checklist">
          <li>
            <Icon icon={ShieldAlert} size={18} />
            <span>
              <strong>Pre-release.</strong> Live mail provider tests are still pending. Homebrew
              signs the desktop app locally on your Mac. Apple has not notarized the build.
            </span>
          </li>
          <li>
            <Icon icon={ShieldAlert} size={18} />
            <span>
              <strong>A review, not an audit.</strong> An independent security review was done and
              its findings fixed and re-checked; it is not a formal audit.{' '}
              <Out href={site.repo('docs/security/review-2026-12.md')}>Read the report</Out>.
            </span>
          </li>
          <li>
            <Icon icon={ShieldAlert} size={18} />
            <span>
              <strong>Classical fallback.</strong> A provider that does not offer hybrid
              post-quantum key exchange gets classical TLS. Passkeys, Apple code signing and
              Tailscale’s transport are not post-quantum and are outside the project’s control.
            </span>
          </li>
          <li>
            <Icon icon={ShieldAlert} size={18} />
            <span>
              <strong>Code running as you wins.</strong> Anything that runs as your user on the
              server machine can read what the server can read. Keep that machine clean and its keys
              apart from its data and backups.
            </span>
          </li>
          <li>
            <Icon icon={EyeOff} size={18} />
            <span>
              <strong>Plaintext on loopback.</strong> The desktop app and a server on the same Mac
              talk over unencrypted HTTP on loopback, which never leaves the machine. Use HTTPS for
              anything else.
            </span>
          </li>
        </ul>
      </section>

      <section className="section" aria-labelledby="report">
        <h2 id="report" className="section__title">
          Found a problem?
        </h2>
        <p className="section__lede">
          Please report vulnerabilities privately, as described in the{' '}
          <Out href={site.repo('SECURITY.md')}>security policy</Out>, not in public issues. The full
          material: <Out href={site.repo('docs/security/README.md')}>security documentation</Out>,{' '}
          <Out href={site.repo('docs/security/data-at-rest.md')}>data at rest</Out>,{' '}
          <Out href={site.repo('docs/security/threat-model.md')}>threat model</Out>.
        </p>
      </section>
    </div>
  );
}
