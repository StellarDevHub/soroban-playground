import os
import re

SKIP_DIRS = {'.git', 'node_modules', 'target', 'data', 'cache', '.next', 'dist', 'coverage', 'brain', '.cargo'}
SKIP_EXTS = {'.png', '.ico', '.woff', '.woff2', '.ttf', '.wasm', '.svg', '.lock', '.jsonl', '.min.js', '.map'}

BIDI_CHARS = [
    '\u202A', '\u202B', '\u202C', '\u202D', '\u202E',
    '\u2066', '\u2067', '\u2068', '\u2069',
    '\u200B', '\u200C', '\u200D', '\u2060', '\uFEFF'
]

SUSPICIOUS_PATTERNS = [
    (re.compile(r'eval\s*\('), 'eval() call'),
    (re.compile(r'new\s+Function\s*\('), 'new Function() call'),
    (re.compile(r'(?:\\x[0-9a-fA-F]{2}){4,}'), 'Hex-escaped string block'),
    (re.compile(r'https?://(?:\d{1,3}\.){3}\d{1,3}'), 'Hardcoded IP address URL'),
    (re.compile(r'discord(?:app)?\.com/api/webhooks'), 'Discord webhook'),
    (re.compile(r'api\.telegram\.org'), 'Telegram bot API'),
    (re.compile(r'pastebin\.com'), 'Pastebin URL'),
    (re.compile(r'ngrok\.io'), 'Ngrok URL'),
    (re.compile(r'requestbin'), 'RequestBin URL'),
    (re.compile(r'webhook\.site'), 'Webhook.site URL'),
    (re.compile(r'/dev/tcp/'), 'Bash reverse shell pattern'),
    (re.compile(r'sh\s+-i'), 'Interactive shell spawn'),
    (re.compile(r'powershell'), 'PowerShell invocation'),
    (re.compile(r'child_process'), 'child_process import'),
]

hits = []
file_count = 0

for root, dirs, files in os.walk('.'):
    # filter in-place to avoid descending into ignored directories
    dirs[:] = [d for d in dirs if d not in SKIP_DIRS and not any(p in os.path.join(root, d) for p in SKIP_DIRS)]
    for f in files:
        if any(f.endswith(ext) for ext in SKIP_EXTS):
            continue
        if 'PRODUCTION' in f or 'AUDIT' in f:
            continue
        path = os.path.join(root, f)
        file_count += 1
        try:
            with open(path, 'r', encoding='utf-8', errors='ignore') as fp:
                for line_no, line in enumerate(fp, 1):
                    for ch in BIDI_CHARS:
                        if ch in line:
                            hits.append((path, line_no, f'Trojan Source / Invisible char {hex(ord(ch))}', line.strip()[:100]))
                    if len(line) > 2000 and not path.endswith(('.json', '.sql', '.map', '.md')):
                        hits.append((path, line_no, f'Very long line ({len(line)} chars)', line.strip()[:100]))
                    for pattern, name in SUSPICIOUS_PATTERNS:
                        if pattern.search(line):
                            hits.append((path, line_no, name, line.strip()[:120]))
        except Exception:
            pass

print(f'Scanned {file_count} files.')
print(f'Found {len(hits)} hits.')
for path, line_no, reason, snippet in hits:
    print(f'{path}:{line_no} [{reason}] -> {snippet}')
