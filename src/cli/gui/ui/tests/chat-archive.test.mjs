import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import ts from 'typescript';

const source = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
const unpackStart = source.indexOf('export async function unpackChatArchive');
const unpackEnd = source.indexOf('async function unpackArchive', unpackStart);
const errorsStart = source.indexOf('export function archiveErrorMessage');
const helpersEnd = source.indexOf('/** Save a binary attachment through the bridge', errorsStart);
assert.ok(unpackStart >= 0 && unpackEnd > unpackStart, 'archive unpack helper boundaries should be present');
assert.ok(errorsStart >= 0 && helpersEnd > errorsStart, 'archive helper end marker should be present');
const helper = source.slice(unpackStart, unpackEnd) + source.slice(errorsStart, helpersEnd);
const js = ts.transpileModule(`const ARCHIVE_ENTRY_LIMIT = 24; const ARCHIVE_RECORD_LIMIT = 128; const ARCHIVE_UNPACKED_LIMIT = 16 * 1024 * 1024; const CAD_BYTE_LIMIT = 64 * 1024 * 1024; const PROMPT_BYTE_LIMIT = 3 * 1024 * 1024; const TEXT_BASENAMES = new Set(['readme']); const utf8ByteLength = value => new TextEncoder().encode(value).length;\n${helper}\nexport { archiveErrorMessage, safeArchiveEntryName, bundleArchiveTextFiles, tarGzipRecords, tarRecords };`, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
const module = await import(`data:text/javascript;base64,${Buffer.from(js).toString('base64')}`);
const userMessageSource = await readFile(new URL('../src/utils/userMessage.ts', import.meta.url), 'utf8');
const userMessageJs = ts.transpileModule(userMessageSource, {
  compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext },
}).outputText;
const userMessageModule = await import(`data:text/javascript;base64,${Buffer.from(userMessageJs).toString('base64')}`);

const file = (name = 'input.zip') => new File([], name);
const chunks = text => async onChunk => { onChunk(new TextEncoder().encode(text)); };
const unzip = async () => [
  { name: 'src/main.rs', uncompressedSize: 12, read: chunks('fn main() {}') },
  { name: '../../notes.txt', uncompressedSize: 12, read: chunks('safe basename') },
  { name: 'empty-dir/', uncompressedSize: 0, read: async () => {}, directory: true },
];

test('keeps folder context in safe labels and discards archive directories', async () => {
  const files = await module.unpackChatArchive(file(), unzip);
  assert.deepEqual(files.map(item => item.name), ['src/main.rs']);
  assert.equal(await files[0].text(), 'fn main() {}');
});

test('rejects unsupported archives and oversized entry lists', async () => {
  await assert.rejects(module.unpackChatArchive(file('input.rar'), unzip), /Only ZIP, TAR/);
  const oversized = { name: 'large.zip', size: 64 * 1024 * 1024 + 1 };
  await assert.rejects(module.unpackChatArchive(oversized, unzip), /64 MiB/);
  await assert.rejects(module.unpackChatArchive(file(), async () =>
    Array.from({ length: 25 }, (_, index) => ({ name: `${index}.txt`, read: chunks('x') }))), /limit is 24/);
  await assert.rejects(module.unpackChatArchive(file(), async () =>
    Array.from({ length: 129 }, (_, index) => ({ name: `dir-${index}/`, directory: true, read: async () => {} }))), /limit is 128/);
});

function makeTarEntry(name, contents, type = '0') {
  const encoder = new TextEncoder();
  const data = encoder.encode(contents);
  const header = new Uint8Array(512);
  const write = (start, size, value) => header.set(encoder.encode(value).subarray(0, size), start);
  const octal = (start, size, value) => write(start, size, `${value.toString(8).padStart(size - 1, '0')}\0`);
  write(0, 100, name);
  octal(100, 8, 0o644);
  octal(108, 8, 0);
  octal(116, 8, 0);
  octal(124, 12, data.length);
  octal(136, 12, 0);
  header.fill(32, 148, 156);
  write(156, 1, type);
  write(257, 6, 'ustar');
  let checksum = 0;
  for (const byte of header) checksum += byte;
  write(148, 8, `${checksum.toString(8).padStart(6, '0')}\0 `);
  const paddedData = new Uint8Array(Math.ceil(data.length / 512) * 512);
  paddedData.set(data);
  return new Uint8Array([...header, ...paddedData]);
}

function makeTarFile(name, contents, type = '0') {
  return new Uint8Array([...makeTarEntry(name, contents, type), ...new Uint8Array(1024)]);
}

function paxPathRecord(path) {
  const body = `path=${path}\n`;
  let length = body.length + 2;
  while (true) {
    const record = `${length} ${body}`;
    if (record.length === length) return record;
    length = record.length;
  }
}

test('reads bounded gzip-compressed TAR files and honors safe PAX paths', { skip: typeof CompressionStream === 'undefined' }, async () => {
  const compress = async bytes => new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(new CompressionStream('gzip'))).arrayBuffer());
  const contents = 'fn main() {}';
  const compressed = await compress(makeTarFile('src/main.rs', contents));
  const archiveFile = new File([compressed], 'project.tar.gz');
  const records = await module.tarGzipRecords(archiveFile);
  const files = await module.unpackChatArchive(archiveFile, async () => records);
  assert.equal(files.length, 1);
  assert.equal(files[0].name, 'src/main.rs');
  assert.equal(await files[0].text(), contents);
  const tgzFile = new File([compressed], 'project.tgz');
  assert.equal((await module.unpackChatArchive(tgzFile, async () => records)).length, 1);

  const pax = makeTarEntry('PaxHeaders.0/main', paxPathRecord('src/renamed-main.rs'), 'x');
  const entry = makeTarEntry('main.rs', contents);
  const withPax = new Uint8Array([...pax, ...entry, ...new Uint8Array(1024)]);
  const metadataFile = new File([await compress(withPax)], 'metadata.tgz');
  const metadataRecords = await module.tarGzipRecords(metadataFile);
  const metadataFiles = await module.unpackChatArchive(metadataFile, async () => metadataRecords);
  assert.equal(metadataFiles[0].name, 'src/renamed-main.rs');

  const longName = makeTarEntry('LongLink', 'src/gnu-long-main.rs\0', 'L');
  const withLongName = new File([await compress(new Uint8Array([...longName, ...entry, ...new Uint8Array(1024)]))], 'gnu-long-name.tgz');
  const longNameRecords = await module.tarGzipRecords(withLongName);
  const longNameFiles = await module.unpackChatArchive(withLongName, async () => longNameRecords);
  assert.equal(longNameFiles[0].name, 'src/gnu-long-main.rs');

  const unsafePax = makeTarEntry('PaxHeaders.0/main', paxPathRecord('../outside.rs'), 'x');
  const unsafeFile = new File([await compress(new Uint8Array([...unsafePax, ...entry, ...new Uint8Array(1024)]))], 'unsafe.tgz');
  const unsafeRecords = await module.tarGzipRecords(unsafeFile);
  await assert.rejects(module.unpackChatArchive(unsafeFile, async () => unsafeRecords), /No files/);
});

test('reads bounded plain TAR uploads', async () => {
  const contents = 'fn main() {}';
  const archive = new File([makeTarFile('src/plain-main.rs', contents)], 'project.tar');
  assert.match(source, /if \(name\.endsWith\('\.tar'\)\) \{\s*return unpackChatArchive\(file, tarRecords, unpackedLimit\);\s*\}/);
  const files = await module.unpackChatArchive(archive, module.tarRecords);
  assert.equal(files.length, 1);
  assert.equal(files[0].name, 'src/plain-main.rs');
  assert.equal(await files[0].text(), contents);
  const filesAtContentLimit = await module.unpackChatArchive(
    archive,
    module.tarRecords,
    contents.length,
  );
  assert.equal(filesAtContentLimit.length, 1, 'TAR headers and padding must not consume the expanded-content budget');
});

test('opens a single-file GZIP upload with the inner filename and known text MIME type', { skip: typeof CompressionStream === 'undefined' }, async () => {
  const text = 'compressed project notes';
  const compressed = await new Response(new Blob([text]).stream().pipeThrough(new CompressionStream('gzip'))).arrayBuffer();
  const archive = new File([compressed], 'README.gz');
  const files = await module.unpackChatArchive(archive, async () => []);
  assert.equal(files.length, 1);
  assert.equal(files[0].name, 'README');
  assert.equal(files[0].type, 'text/plain');
  assert.equal(await files[0].text(), text);
  await assert.rejects(module.unpackChatArchive(archive, async () => [], text.length - 1), /Combined archive contents exceed/);
});

test('rejects oversized unpacked data and empty archives', async () => {
  let decompressionStarted = false;
  await assert.rejects(module.unpackChatArchive(file(), async () => [
    { name: 'huge.txt', uncompressedSize: 16 * 1024 * 1024 + 1, read: async () => {
      decompressionStarted = true;
    } },
  ]), /16 MiB/);
  assert.equal(decompressionStarted, false);
  await assert.rejects(module.unpackChatArchive(file(), async () => [
    { name: 'unexpected.txt', read: async onChunk => onChunk(new Uint8Array(16 * 1024 * 1024 + 1)) },
  ]), /16 MiB/);
  await assert.rejects(module.unpackChatArchive(file(), async () => []), /No files/);
});

test('applies a remaining selection budget before reading archive entries', async () => {
  let decompressionStarted = false;
  await assert.rejects(module.unpackChatArchive(file(), async () => [
    { name: 'remaining.txt', uncompressedSize: 5, read: async () => { decompressionStarted = true; } },
  ], 4), /Combined archive contents exceed/);
  assert.equal(decompressionStarted, false);
});

test('archive entry names cannot escape to paths or control the filesystem', () => {
  assert.equal(module.safeArchiveEntryName('src/report.json'), 'src/report.json');
  assert.equal(module.safeArchiveEntryName('./src/./report.json'), 'src/report.json');
  assert.equal(module.safeArchiveEntryName('../report.json'), null);
  assert.equal(module.safeArchiveEntryName('\\server\\secret.txt'), null);
  assert.equal(module.safeArchiveEntryName(''), null);
  assert.equal(module.safeArchiveEntryName('bad\nname.txt'), null);
  assert.equal(module.safeArchiveEntryName('reports/CON.txt'), null);
  assert.equal(module.safeArchiveEntryName('reports/CONIN$.txt'), null);
  assert.equal(module.safeArchiveEntryName('reports/COM¹.log'), null);
  assert.equal(module.safeArchiveEntryName('reports/trailing-dot.'), null);
  assert.equal(module.safeArchiveEntryName('reports/invalid:name.txt'), null);
  assert.equal(module.safeArchiveEntryName('reports/valid-name.txt'), 'reports/valid-name.txt');
  const nestedLongPath = `${Array.from({ length: 32 }, (_, index) => `folder-${index}`).join('/')}/report.txt`;
  assert.equal(module.safeArchiveEntryName(nestedLongPath), nestedLongPath);
  assert.equal(module.safeArchiveEntryName(`${'x'.repeat(256)}.txt`), null);
});

test('archive errors explain recovery in Arabic and preserve English detail', () => {
  assert.match(module.archiveErrorMessage(new Error('Unpacked archive exceeds the 16 MiB limit.'), true), /١٦ ميبيبايت/);
  assert.match(module.archiveErrorMessage(new Error('Unpacked archive exceeds the 16 MiB limit.'), false), /16 MiB/);
  assert.match(module.archiveErrorMessage(new Error('Combined archive contents exceed the 16 MiB total selection limit.'), true), /إجمالي محتوى الأرشيفات المحددة[\s\S]*أزل أرشيفًا أو اختر ملفات أصغر/);
  assert.match(module.archiveErrorMessage(new Error('Combined archive contents exceed the 128 file limit.'), true), /حد ١٢٨ ملفًا[\s\S]*أزل أرشيفًا/);
  assert.match(module.archiveErrorMessage(new Error('invalid zip data'), true), /تأكد من سلامته/);
  assert.match(module.archiveErrorMessage(new Error('This runtime cannot open gzip-compressed TAR archives.'), true), /لا يدعم إصدار التطبيق الحالي/);
});

test('password-protected and multi-volume ZIP errors explain how to recover in both languages', () => {
  assert.match(module.archiveErrorMessage(new Error('Encrypted zip are not supported'), false), /Password-protected ZIP files cannot be unpacked[\s\S]*create a standard ZIP/);
  assert.match(module.archiveErrorMessage(new Error('Encrypted zip are not supported'), true), /ZIP المحمية بكلمة مرور[\s\S]*أنشئ ZIP عاديًا/);
  assert.match(module.archiveErrorMessage(new Error('Multi-volumes zip are not supported'), false), /Multi-volume ZIP archives cannot be unpacked[\s\S]*one ZIP file/);
  assert.match(module.archiveErrorMessage(new Error('Multi-volumes zip are not supported'), true), /أرشيفات ZIP متعددة الأجزاء[\s\S]*ملف ZIP واحد/);
});

test('bundles archive text with file boundaries and returns binary text entries for normal rejection', async () => {
  const first = new File(['fn main() {}'], 'src/main.rs');
  const second = new File(['[package]'], 'Cargo.toml');
  const binary = new File([new Uint8Array([0, 255])], 'bad.rs');
  const result = await module.bundleArchiveTextFiles('project.zip', [first, second, binary]);
  assert.equal(result.bundle.name, 'contents — project.zip (2 files).txt');
  const contents = await result.bundle.text();
  assert.match(contents, /FILE "src\/main\.rs"/);
  assert.match(contents, /FILE "Cargo\.toml"/);
  assert.deepEqual(result.unreadable.map(item => item.name), ['bad.rs']);
});

test('names a single-file archive bundle with singular wording', async () => {
  const { bundle } = await module.bundleArchiveTextFiles('notes.zip', [new File(['hello'], 'README')]);
  assert.equal(bundle.name, 'contents — notes.zip (1 file).txt');
});

test('bounds generated archive text and reports omitted files while keeping the original archive available', async () => {
  const large = new File(['x'.repeat(2.5 * 1024 * 1024)], 'large.txt');
  const small = new File(['small'], 'small.txt');
  const { bundle, omitted, bytes } = await module.bundleArchiveTextFiles('project.zip', [large, small]);
  assert.ok(bundle.size <= 2.25 * 1024 * 1024);
  assert.equal(bytes, bundle.size);
  assert.equal(omitted, 1);
  assert.equal(await bundle.text(), '--- FILE "small.txt" ---\nsmall\n--- END FILE "small.txt" ---\n\n--- ARCHIVE NOTE ---\n1 text file could not be included in this readable preview. Inspect the original archive if it was attached.');
  const second = await module.bundleArchiveTextFiles('another.zip', [small], 2);
  assert.equal(second.bundle, undefined);
  assert.equal(second.omitted, 1);
  assert.equal(second.bytes, 0);
  const composer = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /Original archive attached · \$\{localizedOmittedCount\} file/);
  assert.match(composer, /'documentPath' in file\s*\? isAr \? `الأرشيف الأصلي مرفق[\s\S]*?: isAr \? `\$\{localizedOmittedCount\} ملفات غير مضمّنة من الأرشيف`/);
  assert.match(composer, /archiveBundleOmissions\.set\(bundled\.bundle, unavailableTextFiles\)/);
  assert.match(composer, /let archiveBundleBudget = Math\.max\(0, PROMPT_BYTE_LIMIT - promptBytes - newTextAttachmentBytes - 8192\)/);
  assert.match(composer, /archiveBundleBudget = Math\.max\(0, archiveBundleBudget - bundled\.bytes\)/);
  assert.match(composer, /if \(unavailableTextFiles\) \{\s*archiveBundleOmissions\.set\(file, unavailableTextFiles\);\s*fallbackArchives\.push\(file\);/);
  assert.match(composer, /files = \[\.\.\.fallbackArchives, \.\.\.expanded\]/);
  assert.match(composer, /const archiveRoots = new WeakMap<File, File>\(\)/);
  assert.match(composer, /archiveRoots\.set\(entry, archiveRoot\)/);
  assert.match(composer, /for \(const file of plan\.rejectedFiles\)/);
  assert.match(composer, /successfullyProcessedFiles\.add\(result\.sourceFile\)/);
  assert.match(composer, /if \(successfullyProcessedFiles\.has\(archive\)\)/);
  assert.match(composer, /const standaloneGzip = file\.name\.toLowerCase\(\)\.endsWith\('\.gz'\)[\s\S]*?const gzipText = standaloneGzip && extracted\.length === 1/);
  assert.ok(composer.includes('if (gzipText && gzipText.size > archiveBundleBudget) {'));
  assert.ok(composer.includes('fallbackArchives.push(file);'));
  assert.ok(composer.includes('readable text does not fit the remaining prompt budget'));
  assert.match(composer, /if \(gzipText\) archiveBundleBudget = Math\.max\(0, archiveBundleBudget - gzipText\.size\)/);
  assert.match(composer, /<span className="w-full text-xs leading-relaxed sm:w-auto"[\s\S]*?Enter to send · Shift\+Enter for a new line/);
  assert.match(composer, /recoveryArchiveCandidates\.push\(archive\)/);
  assert.match(composer, /selected\.some\(item => 'documentPath' in item && item\.name === archive\.name && item\.bytes === archive\.size\)/);
  assert.match(composer, /Some extracted files could not be attached; the original archive \$\{archive\.name\} was attached intact/);
  assert.match(composer, /fallbackArchives\.push\(file\);\s*archiveDetails\.push\(\`\$\{file\.name\}: \$\{archiveErrorMessage/);
  assert.match(composer, /Review the archive handling details; originals are kept intact when unpacking fails if upload limits allow/);
  assert.match(composer, /راجع تفاصيل معالجة الأرشيفات؛ يُرفق الأصل كما هو عند تعذّر الفك إذا سمحت حدود الرفع/);
  assert.doesNotMatch(composer, /Some archives could not be unpacked locally and were attached intact for the agent to inspect/);
  assert.match(composer, /\[\.\.\.PRESERVED_ARCHIVE_FILE_TYPES, \.\.\.ARCHIVE_FILE_TYPES\]\.some\(extension => file\.name\.toLowerCase\(\)\.endsWith\(extension\)\)/);
  assert.match(composer, /if unpacking fails, the original is attached intact/);
  assert.match(composer, /expanded\.push\(entry\);\s*archiveDetails\.push\(isAr/);
  assert.doesNotMatch(composer, /expanded\.push\(\.\.\.bundled\.unreadable\)/);
});

test('skips decoding a file that cannot fit the remaining archive preview budget', async () => {
  const oversized = {
    name: 'large.txt',
    size: 1024,
    arrayBuffer() { throw new Error('oversized content should not be read'); },
  };
  const result = await module.bundleArchiveTextFiles('project.zip', [oversized], 100);
  assert.equal(result.bundle, undefined);
  assert.equal(result.omitted, 1);
  assert.deepEqual(result.unreadable, []);
  assert.equal(result.bytes, 0);
});

test('archive text bundling stops before the next read when attachment processing is cancelled', async () => {
  let readStarted = false;
  const entry = {
    name: 'notes.txt',
    size: 5,
    async arrayBuffer() { readStarted = true; return new TextEncoder().encode('hello').buffer; },
  };
  await assert.rejects(
    module.bundleArchiveTextFiles('project.zip', [entry], 1024, () => true),
    { name: 'AbortError' },
  );
  assert.equal(readStarted, false);

  let readCompleted = false;
  const inFlightEntry = {
    name: 'notes.txt',
    size: 5,
    async arrayBuffer() { readCompleted = true; return new TextEncoder().encode('hello').buffer; },
  };
  await assert.rejects(
    module.bundleArchiveTextFiles('project.zip', [inFlightEntry], 1024, () => readCompleted),
    { name: 'AbortError' },
  );
  assert.equal(readCompleted, true);
  const composer = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /const extracted = await unpackArchive\(file, archiveUnpackedRemaining\);\s*throwIfCancelled\(\);/);
});

test('bundled archive content remains an inspectable attachment in sent chat messages', async () => {
  const { bundle } = await module.bundleArchiveTextFiles('project.zip', [
    new File(['fn main() {}'], 'src/main.rs'),
    new File(['[package]'], 'Cargo.toml'),
  ]);
  const contents = await bundle.text();
  const message = userMessageModule.splitUserMessage(`Please review this project.\n\nAttachment ${JSON.stringify(bundle.name)}\nExtracted from archive: ${JSON.stringify('project.zip')}\n${contents}`);
  assert.equal(message.prose, 'Please review this project.');
  assert.equal(message.files.length, 1);
  assert.equal(message.files[0].kind, 'text');
  assert.equal(message.files[0].name, bundle.name);
  assert.equal(message.files[0].archiveSource, 'project.zip');
  assert.match(message.files[0].text, /FILE "src\/main\.rs"/);
  assert.match(message.files[0].text, /FILE "Cargo\.toml"/);
});

test('generated archive bundles are marked for draft persistence', async () => {
  const composer = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /persistentArchiveBundles\.add\(bundled\.bundle\)/);
  assert.match(composer, /persistentArchiveBundles\.has\(file\) \? \{ persisted: true \} : \{\}/);
  assert.match(composer, /'text' in file && file\.persisted/);
});

test('nested ZIP and GZIP uploads are bounded and keep their archive origin chain', async () => {
  const composer = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  assert.match(composer, /const ARCHIVE_SELECTION_RECORD_LIMIT = 128;/);
  assert.match(composer, /const NESTED_ARCHIVE_DEPTH_LIMIT = 2;/);
  assert.match(composer, /processedArchiveEntries \+= extracted\.length;[\s\S]*?processedArchiveEntries > ARCHIVE_SELECTION_RECORD_LIMIT/);
  assert.match(composer, /pendingFiles\.splice\(nestedInsertionIndex, 0, \{ file: entry, archiveDepth: archiveDepth \+ 1 \}\)/);
  assert.match(composer, /const archiveSource = parentArchive \? `\$\{parentArchive\} → \$\{file\.name\}` : file\.name/);
  assert.match(composer, /nested archive depth is limited to two levels\. Attach this archive separately\./);
});

test('recognizes common extensionless project files as text in archive ingestion', async () => {
  const composer = await readFile(new URL('../src/components/composer/Composer.tsx', import.meta.url), 'utf8');
  const attachmentFiles = await readFile(new URL('../src/utils/attachmentFiles.ts', import.meta.url), 'utf8');
  const names = ['readme', 'license', 'copying', 'notice', 'authors', 'contributors', 'makefile', 'dockerfile', 'gemfile', 'rakefile', 'procfile', 'justfile', 'brewfile', 'vagrantfile', 'cargo.lock', 'package.lock', 'yarn.lock', 'pnpm-lock.yaml', 'composer.lock', 'poetry.lock', 'pipfile.lock', '.gitignore', '.gitattributes', '.editorconfig', '.dockerignore', '.npmrc', '.env', '.env.example', '.env.sample', '.env.template', '.env.local', '.prettierrc', '.eslintrc', '.stylelintrc', '.clang-format', '.clang-tidy'];
  const declaration = attachmentFiles.match(/export const TEXT_BASENAMES = new Set\(\[(.*?)\]\);/s);
  assert.ok(declaration, 'archive text basename list should be present');
  const configured = [...declaration[1].matchAll(/'([^']+)'/g)].map(match => match[1]);
  for (const name of names) assert.ok(configured.includes(name), `${name} should be bundled as readable archive text`);
  assert.match(composer, /TEXT_BASENAMES\.has\(basename\)/);
});
