import assert from 'node:assert/strict';
import test from 'node:test';
import { fromFields, NO_FIELDS, readLink, toFields } from '../frontend/proxy.ts';

const KEY = 'dd000102030405060708090a0b0c0d0e0f';

test('the links Telegram makes are read, with or without what a chat takes away', () => {
  const proxy = { kind: 'mtproto', server: 'proxy.example.org', port: 443, secret: KEY };
  const query = `server=proxy.example.org&port=443&secret=${KEY}`;
  for (const start of ['https://t.me/', 'http://t.me/', 't.me/', 'https://telegram.me/', 'tg://', '  tg:']) {
    assert.deepEqual(readLink(`${start}proxy?${query}`), proxy, start);
  }
  assert.deepEqual(readLink('tg://socks?server=10.0.0.1&port=1080&user=anna&pass=a%26b'),
    { kind: 'socks5', server: '10.0.0.1', port: 1080, username: 'anna', password: 'a&b' });
  assert.deepEqual(readLink('https://t.me/socks?server=10.0.0.1&port=1080'),
    { kind: 'socks5', server: '10.0.0.1', port: 1080, username: '', password: '' });
  assert.equal(readLink('https://t.me/proxy?server=a&port=443&secret=7+/x')?.secret, '7+/x');
});

test('plain addresses may carry a user and a password', () => {
  assert.deepEqual(readLink('socks5://anna:p%40ss:1@host.example:1080'),
    { kind: 'socks5', server: 'host.example', port: 1080, username: 'anna', password: 'p@ss:1' });
  assert.deepEqual(readLink('http://10.0.0.1:8080/'), { kind: 'http', server: '10.0.0.1', port: 8080, username: '', password: '' });
  assert.equal(readLink('socks5://[2001:db8::1]:1080')?.server, '2001:db8::1');
  assert.equal(readLink('socks5://100%@host:1')?.username, '100%');
});

test('anything else is no proxy', () => {
  for (const text of ['', 'proxy.example.org', 'https://t.me/gramvault', 'https://example.org/proxy?server=a&port=1&secret=b',
    `tg://proxy?server=a&secret=${KEY}`, 'tg://proxy?server=a&port=443', 'socks5://host', 'socks5://host:0', 'http://host:70000', 'https://host:443',
    'http://host:8080?x=@evil:80']) {
    assert.equal(readLink(text), null, text);
  }
});

test('the fields give a proxy only when nothing needed is missing, and come back the same', () => {
  const fields = { ...NO_FIELDS, server: ' host ', port: '443' };
  assert.equal(fromFields('mtproto', fields), null);
  assert.equal(fromFields('http', { ...fields, port: '4a' }), null);
  assert.equal(fromFields('http', { ...fields, server: ' ' }), null);
  assert.deepEqual(fromFields('http', fields), { kind: 'http', server: 'host', port: 443, username: '', password: '' });
  for (const link of [`tg://proxy?server=a&port=443&secret=${KEY}`, 'socks5://anna:x@host:1080']) {
    const proxy = readLink(link);
    assert.deepEqual(fromFields(proxy.kind, toFields(proxy)), proxy);
  }
});
