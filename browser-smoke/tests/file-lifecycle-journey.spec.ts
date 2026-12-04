import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';

// The file lifecycle, driven the way Canvas drives it.
//
// Canvas' upload is NOT a single-shot form post. It is three steps:
//
//   1. the PREFLIGHT — `POST /api/v1/courses/:course_id/files` answers
//      `{upload_url, upload_params, file_param}`: where the bytes go, the
//      signed policy they go with, and the name of the field they travel in
//      (`lib/api/v1/attachment.rb:301-470`).
//   2. the UPLOAD — the bytes go to the upload URL with that policy
//      (`post "files_api" => "files#api_create"`, `config/routes.rb:3085`).
//   3. the FINALISATION — `POST /api/v1/files/:id/create_success` answers the
//      attachment (`files#api_create_success`,
//      `app/controllers/files_controller.rb:1228-1246`).
//
// The same spec proves the rest of the lifecycle against the same answers:
// the bytes that were uploaded are the bytes that come back (compared by
// digest, not by size), a byte range answers the slice, a private file is
// not readable by another user, an upload over the quota changes nothing, and
// a deleted file is gone.
//
// The spec drives the port in the `rails-default` posture, where every answer
// carries the `x-star-edge-backend` header — so each step can say which
// backend answered it instead of guessing from the body.

const TEACHER_EMAIL = 'journey-teacher@test.local';
// A real user of another tenant, enrolled nowhere in the journey course
// (`browser-smoke/fixtures/seed-journey.sql:62-72`). It is what makes the
// access-policy check an authorization decision rather than a login failure.
const OUTSIDER_EMAIL = 'journey-outsider@test.local';
const OUTSIDER_ID = 997013;
const PASSWORD = 'SmokeTest-123!';

const COURSE_ID = 997101; // "Journey Parity Course" — the journey fixture's course
// A size no quota allows: the course quota is 50 MB by default and 500 MB
// when the account sets one (`Attachment::CONTEXT_DEFAULT_QUOTA`,
// `app/models/attachment.rb:774`), so a gigabyte is over every quota.
const OVER_QUOTA_SIZE = 1_000_000_000;

const FILENAME = 'lifecycle-upload.txt';
const CONTENT = 'file lifecycle bytes for the browser path\n';

const PILOT_BASE_URL = process.env.STAR_PILOT_BASE_URL;
if (!PILOT_BASE_URL) {
  throw new Error(
    'STAR_PILOT_BASE_URL is not set. This spec drives the port in the pilot ' +
      'posture (STAR_EDGE_MODE=rails-default), where every answer carries the ' +
      'x-star-edge-backend header. The workflow starts that instance; locally, ' +
      'see browser-smoke/README.md ("The pilot posture").',
  );
}
test.use({ baseURL: PILOT_BASE_URL });

/** The header the edge stamps on every answer in a pilot posture. */
const BACKEND_HEADER = 'x-star-edge-backend';

// ---------------------------------------------------------------------------
// Stored results — read the database back, do not trust the answer
// ---------------------------------------------------------------------------

/**
 * Run one read-only query against the same PostgreSQL the port is using.
 *
 * The connection is handed to psql through the PG* environment variables, not
 * as a command-line argument, so the DSN and its password never appear in a
 * process argument list (and therefore never in a failure message).
 */
function sql(query: string): string {
  const dsn = process.env.DATABASE_URL;
  if (!dsn) {
    throw new Error(
      'DATABASE_URL is not set: the stored-result assertions read the ' +
        'database back rather than trusting the answer.',
    );
  }
  const url = new URL(dsn);
  const env: { [key: string]: string | undefined } = {
    ...process.env,
    PGHOST: url.searchParams.get('host') ?? url.hostname,
    PGPORT: url.port || '5432',
    PGUSER: decodeURIComponent(url.username),
    PGDATABASE: url.pathname.replace(/^\//, ''),
  };
  if (url.password) {
    env.PGPASSWORD = decodeURIComponent(url.password);
  }
  return execFileSync('psql', ['-tA', '-q', '-c', query], {
    env,
    encoding: 'utf8',
  }).trim();
}

/** The digest of the bytes the journey uploaded. */
function md5(bytes: Buffer | string): string {
  return createHash('md5').update(bytes).digest('hex');
}

// ---------------------------------------------------------------------------
// The actor
// ---------------------------------------------------------------------------

/**
 * Mint an API token for a user.
 *
 * The browser session answers the API calls; the token answers the routes
 * that read the bearer header (the download of a course file does).
 */
async function mintToken(
  context: APIRequestContext,
  email: string,
): Promise<string> {
  const response = await context.post('/api/v1/auth/login', {
    data: { email, password: PASSWORD },
  });
  expect(response.status()).toBe(200);
  const body = await response.json();
  const token = body.token as string;
  expect(token).toBeTruthy();
  return token;
}

/**
 * Log the teacher in through the real form flow and mint an API token.
 */
async function login(page: Page): Promise<string> {
  // The API token comes FIRST: before the browser session exists there is no
  // session cookie, so the login call is an ordinary API call. Afterwards
  // every call carries the token, which the session bridge leaves alone
  // (an explicit credential short-circuits the cookie transport).
  const token = await mintToken(page.request, TEACHER_EMAIL);

  // The real form flow as well, so the journey proves the session works.
  await page.goto('/dashboard');
  await page.getByLabel('Email').fill(TEACHER_EMAIL);
  await page.getByLabel('Password').fill(PASSWORD);
  await page.getByRole('button', { name: 'Log In' }).click();
  await expect(page).toHaveURL(/\/dashboard$/);

  return token;
}

/** The backend that answered a request. */
function backendOf(headers: Record<string, string>): string | null {
  const name = Object.keys(headers).find((key) => key.toLowerCase() === BACKEND_HEADER);
  return name ? headers[name] : null;
}

test.describe.configure({ mode: 'serial' });

test.describe('file lifecycle: preflight -> upload -> finalise -> bytes -> range -> quota -> delete', () => {
  let token = '';
  let fileId = 0;

  test('the upload handshake stores the bytes and the metadata Canvas stores', async ({
    page,
  }) => {
    token = await login(page);

    // 1. The preflight.
    const preflight = await page.request.post(`/api/v1/courses/${COURSE_ID}/files`, {
      headers: { Authorization: `Bearer ${token}` },
      data: {
        filename: FILENAME,
        content_type: 'text/plain',
        size: CONTENT.length,
      },
    });
    expect(preflight.status()).toBe(200);
    expect(backendOf(preflight.headers())).toBe('rust');
    const answer = await preflight.json();
    expect(answer.file_param).toBe('attachment[uploaded_data]');
    expect(String(answer.upload_url)).toContain('/files_api');
    // Canvas answers the signed policy and the place the bytes belong.
    expect(answer.upload_params.Filename).toBe(FILENAME);
    expect(String(answer.upload_params.key)).toContain('/');
    expect(answer.upload_params.acl).toBe('private');
    expect(String(answer.upload_params.Policy).length).toBeGreaterThan(0);
    expect(String(answer.upload_params.Signature).length).toBeGreaterThan(0);
    expect(answer.upload_params['content-type']).toBe('text/plain');

    // 2. The bytes, with the signed policy.
    const uploadPath = new URL(String(answer.upload_url)).pathname;
    const multipart: Record<string, unknown> = {};
    for (const [key, value] of Object.entries(answer.upload_params)) {
      multipart[key] = value;
    }
    multipart[String(answer.file_param)] = {
      name: FILENAME,
      mimeType: 'text/plain',
      buffer: Buffer.from(CONTENT, 'utf8'),
    };
    const uploaded = await page.request.post(uploadPath, {
      headers: { Authorization: `Bearer ${token}` },
      multipart,
      // The upload answers a redirect to the success url; the journey wants
      // to see that redirect itself, not the answer behind it.
      maxRedirects: 0,
    });
    expect(uploaded.status()).toBe(302);
    const location = uploaded.headers()['location'];
    expect(location).toBeTruthy();

    // 3. The finalisation.
    const finalised = await page.request.post(String(location), {
      headers: { Authorization: `Bearer ${token}` },
    });
    expect(finalised.status()).toBe(200);
    expect(backendOf(finalised.headers())).toBe('rust');
    const attachment = await finalised.json();
    fileId = attachment.id as number;
    expect(fileId).toBeGreaterThan(0);
    expect(attachment.display_name).toBe(FILENAME);

    // The row records the digest of the bytes, the size and the state —
    // the three Canvas records (`attachments.md5`, `.size`, `.file_state`).
    const row = sql(
      `SELECT md5, size, file_state, storage_key FROM files WHERE id = ${fileId}`,
    ).split('|');
    expect(row[0]).toBe(md5(CONTENT));
    expect(Number(row[1])).toBe(Buffer.byteLength(CONTENT));
    expect(row[2]).toBe('available');
    expect(row[3]).toContain(FILENAME);
  });

  test('the bytes that were uploaded are the bytes that come back', async ({ page }) => {
    const download = await page.request.get(`/api/v1/files/${fileId}/download`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    expect(download.status()).toBe(200);
    expect(backendOf(download.headers())).toBe('rust');
    const body = await download.body();
    expect(md5(body)).toBe(md5(CONTENT));
    expect(body.toString('utf8')).toBe(CONTENT);

    // A byte range answers the slice, with the range of the whole file.
    const ranged = await page.request.get(`/api/v1/files/${fileId}/download`, {
      headers: { Authorization: `Bearer ${token}`, Range: 'bytes=0-3' },
    });
    expect(ranged.status()).toBe(206);
    expect(ranged.headers()['content-range']).toBe(
      `bytes 0-3/${Buffer.byteLength(CONTENT)}`,
    );
    expect((await ranged.body()).toString('utf8')).toBe(CONTENT.slice(0, 4));
  });

  test('the file is private: another user cannot read it', async ({ request }) => {
    // The file is private — Canvas' `file_state` for an uploaded file is
    // "available", and only a "public" attachment is readable without a
    // right in its context (`app/models/attachment.rb`).
    expect(sql(`SELECT file_state FROM files WHERE id = ${fileId}`)).toBe('available');

    // The outsider is a real, logged-in user of another tenant: the denial is
    // an authorization decision, not an authentication failure. The fixture
    // says why: the outsider holds no enrollment in this course.
    const enrollments = sql(
      `SELECT count(*) FROM enrollments WHERE course_id = ${COURSE_ID} ` +
        `AND user_id = ${OUTSIDER_ID}`,
    );
    expect(Number(enrollments), 'the outsider must hold no enrollment').toBe(0);

    const outsiderToken = await mintToken(request, OUTSIDER_EMAIL);

    // No verifier, no JWT: the outsider holds nothing but their own token, so
    // the port must refuse — Canvas answers `render_unauthorized_action`
    // (`app/controllers/application_controller.rb:1372`) for an attachment the
    // caller may not read.
    const denied = await request.get(`/api/v1/files/${fileId}/download`, {
      headers: { Authorization: `Bearer ${outsiderToken}` },
    });
    expect(denied.status()).toBe(403);
    expect(backendOf(denied.headers())).toBe('rust');

    // The refusal leaks neither the bytes nor their digest.
    const body = await denied.body();
    expect(body.toString('utf8')).not.toContain(CONTENT);
    expect(md5(body)).not.toBe(md5(CONTENT));
  });

  test('an upload over the quota is refused and changes nothing', async ({ page }) => {
    const before = sql(`SELECT COUNT(*) FROM files WHERE course_id = ${COURSE_ID}`);
    const refused = await page.request.post(`/api/v1/courses/${COURSE_ID}/files`, {
      headers: { Authorization: `Bearer ${token}` },
      data: {
        filename: 'over-quota.txt',
        content_type: 'text/plain',
        size: OVER_QUOTA_SIZE,
      },
    });
    expect(refused.status()).toBe(400);
    expect((await refused.json()).message).toBe('file size exceeds quota');
    const after = sql(`SELECT COUNT(*) FROM files WHERE course_id = ${COURSE_ID}`);
    expect(after).toBe(before);
  });

  test('a deleted file is gone', async ({ page }) => {
    const deleted = await page.request.delete(`/api/v1/files/${fileId}`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    expect(deleted.status()).toBe(200);

    const download = await page.request.get(`/api/v1/files/${fileId}/download`, {
      headers: { Authorization: `Bearer ${token}` },
    });
    expect(download.status()).toBe(404);

    expect(sql(`SELECT COUNT(*) FROM files WHERE id = ${fileId}`)).toBe('0');
  });
});
