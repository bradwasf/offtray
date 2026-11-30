/**
 * Throwaway test PKI generated at runtime. Nothing is written to disk and no
 * key or certificate is ever committed. Clients trust the returned CA
 * explicitly; system trust stores are never touched.
 */
import { generate } from 'selfsigned';

export type TestCertificateVariant =
  /** Leaf signed by the returned CA, valid now, SANs = the requested hostnames. */
  | 'valid'
  /** Signed by the returned CA, but expired yesterday. */
  | 'expired'
  /** Signed by the returned CA, but issued for a different hostname. */
  | 'wrong-hostname'
  /** Valid leaf signed by a different CA than the one returned. */
  | 'untrusted-ca'
  /** Self-signed leaf; the returned CA did not issue it. */
  | 'self-signed';

export interface TestPki {
  /** PEM of the CA a client should trust for this test. */
  caCertPem: string;
  /** Server key and certificate (PEM) to load into the fake server. */
  serverKeyPem: string;
  serverCertPem: string;
  hostnames: string[];
  variant: TestCertificateVariant;
}

const DAY = 24 * 60 * 60 * 1000;

interface CaMaterial {
  key: string;
  cert: string;
}

async function createCa(commonName: string): Promise<CaMaterial> {
  const ca = await generate([{ name: 'commonName', value: commonName }], {
    keyType: 'ec',
    curve: 'P-256',
    algorithm: 'sha256',
    notBeforeDate: new Date(Date.now() - DAY),
    notAfterDate: new Date(Date.now() + 7 * DAY),
    extensions: [
      { name: 'basicConstraints', cA: true, critical: true },
      { name: 'keyUsage', keyCertSign: true, cRLSign: true, critical: true },
    ],
  });
  return { key: ca.private, cert: ca.cert };
}

async function createLeaf(
  hostnames: string[],
  issuer: CaMaterial | null,
  validity: { notBefore: Date; notAfter: Date },
): Promise<{ key: string; cert: string }> {
  const leaf = await generate(
    [{ name: 'commonName', value: hostnames[0] ?? 'server.example.test' }],
    {
      keyType: 'ec',
      curve: 'P-256',
      algorithm: 'sha256',
      notBeforeDate: validity.notBefore,
      notAfterDate: validity.notAfter,
      ...(issuer ? { ca: { key: issuer.key, cert: issuer.cert } } : {}),
      extensions: [
        { name: 'basicConstraints', cA: false, critical: true },
        { name: 'keyUsage', digitalSignature: true, critical: true },
        { name: 'extKeyUsage', serverAuth: true },
        { name: 'subjectAltName', altNames: hostnames.map((value) => ({ type: 2, value })) },
      ],
    },
  );
  return { key: leaf.private, cert: leaf.cert };
}

/**
 * Creates a CA and a server certificate for `hostnames` (reserved test names,
 * e.g. `imap.example.test`). The variant selects a defect for negative tests.
 */
export async function createTestPki(
  options: { hostnames?: string[]; variant?: TestCertificateVariant } = {},
): Promise<TestPki> {
  const hostnames = options.hostnames ?? ['imap.example.test', 'smtp.example.test'];
  const variant = options.variant ?? 'valid';
  const ca = await createCa('Throwaway Test CA');
  const now = Date.now();
  const current = { notBefore: new Date(now - DAY), notAfter: new Date(now + 2 * DAY) };
  let leaf: { key: string; cert: string };
  switch (variant) {
    case 'valid':
      leaf = await createLeaf(hostnames, ca, current);
      break;
    case 'expired':
      leaf = await createLeaf(hostnames, ca, {
        notBefore: new Date(now - 10 * DAY),
        notAfter: new Date(now - DAY),
      });
      break;
    case 'wrong-hostname':
      leaf = await createLeaf(['unrelated.example.invalid'], ca, current);
      break;
    case 'untrusted-ca': {
      const otherCa = await createCa('Other Throwaway CA');
      leaf = await createLeaf(hostnames, otherCa, current);
      break;
    }
    case 'self-signed':
      leaf = await createLeaf(hostnames, null, current);
      break;
  }
  return {
    caCertPem: ca.cert,
    serverKeyPem: leaf.key,
    serverCertPem: leaf.cert,
    hostnames,
    variant,
  };
}
