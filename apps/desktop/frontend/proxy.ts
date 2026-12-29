// The proxy to Telegram as the form reads it: links, and the fields by hand.

export type ProxyKind = 'mtproto' | 'socks5' | 'http';
/** What the form holds; the port is text while it is typed. */
export type ProxyFields = { server: string; port: string; username: string; password: string; secret: string };
/** What the core takes and gives back. */
export type Proxy = { server: string; port: number } & (
  { kind: 'mtproto'; secret: string } | { kind: 'socks5' | 'http'; username: string; password: string });
/** The saved one, without its secrets. */
export type ProxyInfo = { enabled: boolean; kind: ProxyKind; server: string; port: number };

/** The names of the protocols, the same in every language, and their usual ports. */
export const PROTOCOLS: Record<ProxyKind, { name: string; port: string }> = {
  mtproto: { name: 'MTProto', port: '443' },
  socks5: { name: 'SOCKS5', port: '1080' },
  http: { name: 'HTTP', port: '8080' },
};

export const NO_FIELDS: ProxyFields = { server: '', port: '', username: '', password: '', secret: '' };

/** The proxy the fields describe, or null while something needed is missing. */
export function fromFields(kind: ProxyKind, fields: ProxyFields): Proxy | null {
  // An IPv6 address is written in brackets before a port, and used without.
  const server = fields.server.trim().replace(/^\[(.+)\]$/, '$1');
  const port = /^\d{1,5}$/.test(fields.port.trim()) ? Number(fields.port) : 0;
  if (!server || port < 1 || port > 65535) return null;
  if (kind !== 'mtproto') return { kind, server, port, username: fields.username, password: fields.password };
  const secret = fields.secret.trim();
  return secret ? { kind, server, port, secret } : null;
}

export function toFields(proxy: Proxy): ProxyFields {
  return { ...NO_FIELDS, ...(proxy.kind === 'mtproto' ? { secret: proxy.secret } : { username: proxy.username, password: proxy.password }),
    server: proxy.server, port: String(proxy.port) };
}

function decoded(text: string): string {
  try { return decodeURIComponent(text); } catch { return text; }
}

/**
 * The proxy of a link: the ones Telegram makes (`https://t.me/proxy`,
 * `tg://proxy` and the same with `socks`), or `socks5://` and `http://`
 * with the user and the password before the address, if any.
 */
export function readLink(text: string): Proxy | null {
  const link = text.trim();
  const telegram = /^(?:(?:https?:\/\/)?(?:t|telegram)\.me\/|tg:(?:\/\/)?)(proxy|socks)\/?\?([^#\s]+)/i.exec(link);
  if (telegram) {
    const values = new URLSearchParams(telegram[2]);
    const value = (name: string) => values.get(name) ?? '';
    return fromFields(telegram[1].toLowerCase() === 'proxy' ? 'mtproto' : 'socks5', {
      server: value('server'), port: value('port'), username: value('user'), password: value('pass'),
      // A plus of the key reads as a space in a link.
      secret: value('secret').replaceAll(' ', '+'),
    });
  }
  const plain = /^(socks5|http):\/\/(?:([^\s/?#]*)@)?(\[[^\]\s]+\]|[^\s:/?#@]+):(\d{1,5})\/?$/i.exec(link);
  if (!plain) return null;
  const [username, ...password] = (plain[2] ?? '').split(':');
  return fromFields(plain[1].toLowerCase() as ProxyKind, {
    ...NO_FIELDS, server: plain[3], port: plain[4], username: decoded(username), password: decoded(password.join(':')),
  });
}
