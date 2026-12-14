import type { DnsProtocol, ResolverRequest } from '../types';

export const ports = { udp: 53, tcp: 53, doh: 443, dot: 853, doq: 853 } as const;
export type ResolverDraft = {
  protocol: DnsProtocol;
  server: string;
  port: string;
  domain: string;
  bootstrap: string;
  ipv6: boolean;
  compare: boolean;
};

const hostname = (s: string) => s.length <= 253 && !/^[\d.]+$/.test(s) &&
  s.split('.').every(label => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/i.test(label));
const ipv4 = (s: string) => s.split('.').length === 4 && s.split('.').every(n => /^(0|[1-9]\d?\d?)$/.test(n) && +n <= 255);
function ipv6(s: string) {
  if (!s.includes(':') || !/^[\da-f:.]+$/i.test(s)) return false;
  try { return !!new URL(`https://[${s}]`).hostname; } catch { return false; }
}

export function resolverRequest(draft: ResolverDraft): ResolverRequest | null {
  const { protocol, compare, ipv6: queryV6 } = draft;
  const domain = draft.domain.trim().replace(/\.$/, '');
  const bootstrap = draft.bootstrap.trim() || null;
  let server = draft.server.trim();
  if (!hostname(domain) || !server || server.length > 2048 || /[\s\\]/.test(server) ||
      (bootstrap && !ipv4(bootstrap) && !ipv6(bootstrap))) return null;
  let embedded: string | undefined;
  let host: string;
  if (protocol === 'doh') {
    if (!/^https:\/\/[^/?#@]+(?:[/?]|$)/i.test(server) || /#/.test(server)) return null;
    try {
      const url = new URL(server);
      if (!url.hostname || url.username || url.password) return null;
      host = url.hostname.replace(/^\[|\]$/g, '');
      embedded = url.port || '443';
      server = url.href;
    } catch { return null; }
  } else {
    const match = /^(?:\[([\da-f:.]+)\]|([^:[\]]+))(?::(\d+))?$/i.exec(server);
    if (match) {
      if (match[1] && !ipv6(match[1])) return null;
      server = match[1] || match[2];
      embedded = match[3];
    } else if (!ipv6(server)) return null;
    host = server;
  }
  if (ipv4(host) || ipv6(host)) {
    if (bootstrap) return null;
  } else if (!hostname(host)) return null;
  const field = protocol === 'doh' ? '' : draft.port.trim();
  if (field && (!/^\d+$/.test(field) || (embedded && Number(embedded) !== Number(field)))) return null;
  const port = Number(field || embedded || ports[protocol]);
  if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
  return { protocol, server, port, bootstrap, domain, ipv6: queryV6, compare };
}

export function resolverLabel({ protocol, server, port }: ResolverRequest) {
  // The path and query may contain private identifiers.
  const host = protocol === 'doh' ? new URL(server).hostname : server.includes(':') ? `[${server}]` : server;
  return `${protocol.toUpperCase()} · ${host}:${port}`;
}
