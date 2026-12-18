import { test, expect, type Page, type APIResponse, type Response } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

// ---------------------------------------------------------------------------
// The onboarding/login journey — ledger rows UI-01 and UI-02.
//
// UI-01 asks for the seven points to be PROVED, not rendered:
//
//   1. NETWORK ATTRIBUTION — every request the page makes is attributed: the
//      REST route, the GraphQL operation, the job it enqueues, the files it
//      reads; and where Canvas answers it.
//   2. STORED OUTCOME      — what the journey WROTE is in the port's database,
//      and it is the row Canvas would have written.
//   3. DENIED ROLE         — the SAME journey, run as a role that may not do
//      it, is refused the way Canvas refuses it.
//   4. RELOAD              — the journey survives a reload, so the outcome was
//      stored and not merely held in the client.
//   5. ACCESSIBILITY/KEYBOARD — the journey is operable by keyboard, and its
//      focus order and labels are usable.
//   6. LOCALIZATION        — a locale changes the page the way Canvas changes
//      it, including the formats a date, a number and a string take.
//   7. ERROR STATES        — the failure paths are Canvas' failure paths,
//      including the status and the body.
//
// The map (page -> actors -> API/GraphQL/jobs/files, with the Canvas line for
// every piece) lives next to this spec:
//   browser-smoke/journeys/onboarding-login.md
//
// This spec drives the PORT in the pilot posture (STAR_EDGE_MODE=rails-default),
// where every answer carries `x-star-edge-backend`. A journey that cannot say
// which backend answered proves nothing, so the spec refuses to run without
// that instance.
//
// The fixture is browser-smoke/fixtures/seed-onboarding.sql. Every account in
// it has exactly one job: the port's login rate limiter counts consecutive
// failures PER EMAIL and a lock lasts 30 minutes, so an account one step
// fails against must not be an account another step logs in with.

// ---------------------------------------------------------------------------
// The pilot instance
// ---------------------------------------------------------------------------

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

// ---------------------------------------------------------------------------
// The fixture's actors
// ---------------------------------------------------------------------------

const PASSWORD = 'SmokeTest-123!';

const TEACHER_ID = 998011;
const TEACHER_EMAIL = 'onboarding-teacher@test.local';

const STUDENT_ID = 998012;
const STUDENT_EMAIL = 'onboarding-student@test.local';

// Canvas refuses this account at login: `pseudonym.user.unavailable?` is
// `deleted?` (app/models/user.rb:1238-1240) and `login_assertions_for_user`
// returns nil for it (app/models/pseudonym.rb:379), so
// app/controllers/login/canvas_controller.rb:150-153 answers
// "That user account has been deleted.  Please contact your system administrator
// to have your account re-activated."
const DELETED_ID = 998013;
const DELETED_EMAIL = 'onboarding-deleted@test.local';

// The account the journey fails against ten times, to reach the limiter.
const LOCKOUT_EMAIL = 'onboarding-lockout@test.local';

// The account the journey fails against once, with the right email and the
// wrong password.
const BAD_PASS_EMAIL = 'onboarding-badpass@test.local';

// An email that is in no row at all.
const UNKNOWN_EMAIL = 'onboarding-nobody@test.local';

const COURSE_ID = 998101;

// ---------------------------------------------------------------------------
// Backend attribution
// ---------------------------------------------------------------------------

/** The header the edge stamps on every answer in a pilot posture. */
const BACKEND_HEADER = 'x-star-edge-backend';

/** The marker the stub fallback answers with (see edge/stub_canvas.py). */
const UPSTREAM_MARKER = 'x-upstream-marker';

/**
 * The `METHOD /path` pairs the edge answers with the port.
 *
 * This is the SAME string the edge reads (`STAR_EDGE_RUST_ROUTES`), so the
 * rule the fallback's hit log is read against is the pilot's own statement of
 * what the port owns — not a second hand-written list that can drift from it.
 */
const RUST_ROUTES = process.env.STAR_EDGE_RUST_ROUTES;
if (!RUST_ROUTES) {
  throw new Error(
    'STAR_EDGE_RUST_ROUTES is not set: the fallback hit log is read against ' +
      'the allowlist the edge itself uses, and without it the spec cannot say ' +
      'whether a request the port owns fell back. The workflow sets it; ' +
      'locally, copy it from .github/workflows/browser-smoke.yml.',
  );
}

/** One `METHOD /path` pair, parsed the way the edge parses it. */
type EnabledRoute = { method: string; segments: string[] };

/** The methods Canvas serves — the edge refuses to start on any other one. */
const EDGE_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD', 'OPTIONS'];

function parseAllowlist(value: string): EnabledRoute[] {
  const routes: EnabledRoute[] = [];
  for (const raw of value.split(/[,\n]/)) {
    const entry = raw.trim();
    if (entry === '') continue;
    const match = /^([A-Za-z]+)[ \t]+(\/\S*)$/.exec(entry);
    if (!match) {
      throw new Error(`the allowlist entry \`${entry}\` is not \`METHOD /path\``);
    }
    const method = match[1].toUpperCase();
    if (!EDGE_METHODS.includes(method)) {
      throw new Error(`the allowlist entry \`${entry}\` names no method Canvas serves`);
    }
    routes.push({ method, segments: match[2].split('/') });
  }
  if (routes.length === 0) {
    throw new Error(
      'the allowlist is empty: an empty allowlist decides every request for ' +
        'Canvas, so the hit log could not tell a leak from the posture working',
    );
  }
  return routes;
}

const PORT_ROUTES = parseAllowlist(RUST_ROUTES);

/**
 * Whether the edge would decide this request for the port.
 *
 * This mirrors `EdgePolicy::decide` (migration/crates/star-proxy/src/edge.rs):
 * `/health` is the edge's own probe and is never delegated, and a request is
 * the port's when the allowlist names its method and its path.
 */
function edgeDecidesRust(method: string, path: string): boolean {
  if (path === '/health') return true;
  const segments = path.split('/');
  return PORT_ROUTES.some(
    (route) =>
      route.method === method.toUpperCase() &&
      route.segments.length === segments.length &&
      route.segments.every((segment, index) => {
        const candidate = segments[index];
        // A `{name}` stands for exactly one non-empty segment; every other
        // segment stands for itself.
        if (segment.length > 2 && segment.startsWith('{') && segment.endsWith('}')) {
          return candidate !== '';
        }
        return candidate === segment;
      }),
  );
}

type Attributed = {
  method: string;
  path: string;
  status: number;
  backend: string | null;
};

/**
 * Collects the attribution header of every answer the browser receives, so a
 * step can assert which backend answered it — and not merely that the page
 * loaded.
 */
class BackendAttribution {
  readonly responses: Attributed[] = [];

  constructor(page: Page) {
    page.on('response', (response) => {
      const url = new URL(response.url());
      this.responses.push({
        method: response.request().method(),
        path: url.pathname,
        status: response.status(),
        backend: response.headers()[BACKEND_HEADER] ?? null,
      });
    });
  }

  /** The answers the edge decides for the port. */
  portOwned(): Attributed[] {
    return this.responses.filter((r) => edgeDecidesRust(r.method, r.path));
  }
}

/** Assert one API answer was served by the port. */
function expectRust(response: APIResponse, what: string): void {
  expect(
    response.headers()[BACKEND_HEADER],
    `${what} must be answered by the port (${BACKEND_HEADER}: rust)`,
  ).toBe('rust');
}

/** Assert one page answer was served by the port. */
function expectRustPage(response: Response | null, what: string): void {
  expect(response, `${what}: no response`).not.toBeNull();
  expect(
    response!.headers()[BACKEND_HEADER],
    `${what} must be answered by the port (${BACKEND_HEADER}: rust)`,
  ).toBe('rust');
}

// ---------------------------------------------------------------------------
// Stored results — read the database back, do not trust the page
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
        'database back rather than trusting the rendered page.',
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

// ---------------------------------------------------------------------------
// The stub fallback's hit log
// ---------------------------------------------------------------------------

type StubHit = { method: string; path: string; query: string };

/** Every request the stub fallback answered. */
function stubHits(): StubHit[] {
  const file = process.env.STAR_STUB_HITS;
  if (!file) {
    throw new Error(
      'STAR_STUB_HITS is not set: without the fallback hit log the spec ' +
        'cannot prove the journey never fell back to Rails.',
    );
  }
  if (!existsSync(file)) {
    return [];
  }
  return readFileSync(file, 'utf8')
    .split('\n')
    .filter((line) => line.trim() !== '')
    .map((line) => JSON.parse(line) as StubHit);
}

/**
 * The control probe's path: deliberately NOT on the allowlist, and used by
 * this spec alone, so its hit count in the shared log is this spec's own.
 */
const CONTROL_PATH = '/api/v1/users/self/communication_preferences';

// ---------------------------------------------------------------------------
// Verdicts — what passed, and why
// ---------------------------------------------------------------------------

type Verdict = {
  point: string;
  verdict: 'PROVED' | 'DEVIATION' | 'NOT PROVABLE';
  detail: string;
};

const verdicts: Verdict[] = [];

function record(point: string, verdict: Verdict['verdict'], detail: string): void {
  verdicts.push({ point, verdict, detail });
}

/**
 * Write the verdict list next to the Playwright artifacts, so the gap list is
 * a file the owner can read and diff, not only a red test. Deliberately
 * without a timestamp: the file is meant to be comparable between runs.
 */
function writeVerdicts(): void {
  const file = join('test-results', 'onboarding-login-verdicts.json');
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(
    file,
    `${JSON.stringify({ spec: 'onboarding-login-journey', verdicts }, null, 2)}\n`,
  );
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/** The CSRF token the page's own form carries, read from the cookie jar. */
async function csrfToken(page: Page): Promise<string> {
  const cookie = (await page.context().cookies()).find((c) => c.name === 'star_csrf');
  if (!cookie) {
    throw new Error(
      'the page did not set the star_csrf cookie: the double-submit pair is ' +
        'what the credential post is checked against',
    );
  }
  return cookie.value;
}

/**
 * Log in through the real form flow. Entering via /dashboard (instead of
 * /login directly) makes the redirect chain populate the hidden `next`
 * field, so a successful POST always lands back on /dashboard.
 */
async function loginViaForm(page: Page, email: string): Promise<void> {
  await page.goto('/dashboard');
  await expect(page).toHaveURL(/\/login\?next=/);
  await expect(page.locator('#login_form')).toBeVisible();

  await page.getByLabel('Email').fill(email);
  await page.getByLabel('Password').fill(PASSWORD);
  await page.getByRole('button', { name: 'Log In' }).click();

  await expect(page).toHaveURL(/\/dashboard$/);
}

/** The port's minted session token, decoded (it is a JWT, not an opaque id). */
function decodeJwt(token: string): { sub: number; role: string; exp: number } {
  const parts = token.split('.');
  if (parts.length !== 3) {
    throw new Error('the star_session cookie is not a JWT');
  }
  const payload = parts[1].replace(/-/g, '+').replace(/_/g, '/');
  return JSON.parse(Buffer.from(payload, 'base64').toString('utf8')) as {
    sub: number;
    role: string;
    exp: number;
  };
}

/** The current user the port's ENV names (the inline js_env block). */
async function envUserId(page: Page): Promise<number | undefined> {
  return page.evaluate<number | undefined>(
    () => (window as { ENV?: { current_user_id?: number } }).ENV?.current_user_id,
  );
}

/** The port's own dashboard-cards API answer. */
async function dashboardCards(page: Page): Promise<Array<Record<string, unknown>>> {
  const response = await page.request.get('/api/v1/dashboard/dashboard_cards');
  expect(response.status(), 'the dashboard cards answer 200').toBe(200);
  expectRust(response, 'the dashboard cards');
  const body = (await response.json()) as Array<Record<string, unknown>>;
  return body;
}

/**
 * The journey is ordered: each step needs what the previous one stored. A
 * failure skips the rest of the group, so the steps that measure a gap are
 * LAST — nothing that could be proven is hidden behind them.
 */
test.describe.configure({ mode: 'serial' });

test.describe('journey: onboarding — the login page, the credential post, the session, the logout', () => {
  test.afterAll(() => {
    writeVerdicts();
  });

  test('1. the login page is the port\'s, is labelled, and is operable by keyboard', async ({
    page,
  }) => {
    const attribution = new BackendAttribution(page);

    // NETWORK ATTRIBUTION: the page itself is the port's answer.
    const response = await page.goto('/login?next=/dashboard');
    expect(response?.status(), 'the login page answers 200').toBe(200);
    expectRustPage(response, 'the login page');

    // The form contract Canvas renders
    // (app/views/login/canvas/_new_login_content.html.erb:54) and the port
    // mirrors (migration/crates/star-ui/templates/login.html:30).
    await expect(page.locator('#login_form')).toHaveAttribute('method', 'post');
    await expect(page.locator('#login_form')).toHaveAttribute('action', '/login/canvas');
    await expect(page.locator('#login_form input[name="_csrf"]')).toHaveCount(1);
    await expect(page.locator('#login_form input[name="next"]')).toHaveValue('/dashboard');

    // Canvas' own field ids and names: `f.label :unique_id` +
    // `f.text_field :unique_id` (…_new_login_content.html.erb:62-63) and
    // `f.label :password` + `f.password_field :password` (…:66-67).
    await expect(page.locator('#pseudonym_session_unique_id')).toHaveAttribute('name', 'email');
    await expect(page.locator('#pseudonym_session_password')).toHaveAttribute('name', 'password');

    // ACCESSIBILITY: the label/for pair is what makes the fields findable by
    // their accessible name.
    await expect(page.getByLabel('Email')).toHaveAttribute('id', 'pseudonym_session_unique_id');
    await expect(page.getByLabel('Password')).toHaveAttribute('id', 'pseudonym_session_password');

    // Canvas' visually hidden heading (…_new_login_content.html.erb:55-57) and
    // its submit control, `submit_tag t('log_in', 'Log In')` (…:81).
    await expect(page.locator('h1.screenreader-only')).toHaveText('Log In');
    await expect(page.getByRole('button', { name: 'Log In' })).toHaveCount(1);

    // The port announces the error region (star-ui/templates/login.html:22);
    // Canvas renders its flash through the bundle.
    await expect(page.locator('#login_error')).toHaveAttribute('aria-live', 'assertive');

    // Canvas focuses the handle field (…_new_login_content.html.erb:63).
    await expect(page.locator('#pseudonym_session_unique_id')).toBeFocused();

    // KEYBOARD: Tab walks the form in the order the DOM declares, and the
    // journey completes with the keyboard alone.
    await page.keyboard.press('Tab');
    await expect(page.locator('#pseudonym_session_password')).toBeFocused();
    await page.keyboard.press('Tab');
    await expect(page.getByRole('button', { name: 'Log In' })).toBeFocused();

    await page.locator('#pseudonym_session_unique_id').focus();
    await page.keyboard.type(TEACHER_EMAIL);
    await page.keyboard.press('Tab');
    await page.keyboard.type(PASSWORD);
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/\/dashboard$/);

    // Every request the port owns was answered by the port.
    const wrong = attribution.portOwned().filter((r) => r.backend !== 'rust');
    expect(wrong, 'every request the port owns was answered by the port').toEqual([]);

    record(
      '5. accessibility / keyboard',
      'PROVED',
      'the login page carries Canvas\' field ids and its hidden heading; the ' +
        'labels resolve by accessible name; the handle field takes focus on ' +
        'load; Tab walks email -> password -> Log In and Enter submits the ' +
        'form, which lands the journey on /dashboard',
    );
    record(
      '1. network attribution',
      'PROVED',
      'GET /login and the shell\'s assets were answered by the port ' +
        `(${BACKEND_HEADER}: rust)`,
    );
  });

  test('2. the teacher logs in: the network, the stored outcome and the reload', async ({
    page,
  }) => {
    const attribution = new BackendAttribution(page);

    // The row before the journey: the login must not change it.
    const stampedBefore = sql(
      `SELECT coalesce(last_logged_out::text, 'NULL') FROM users WHERE id = ${TEACHER_ID}`,
    );

    await page.goto('/dashboard');
    await expect(page).toHaveURL(/\/login\?next=/);
    await expect(page.locator('#login_form')).toBeVisible();

    await page.getByLabel('Email').fill(TEACHER_EMAIL);
    await page.getByLabel('Password').fill(PASSWORD);

    const [posted] = await Promise.all([
      page.waitForResponse(
        (r) => r.url().endsWith('/login/canvas') && r.request().method() === 'POST',
      ),
      page.getByRole('button', { name: 'Log In' }).click(),
    ]);

    // The port's answer to the credential post: 303 to the `next` it was
    // given (migration/crates/star-ui/src/handlers/login.rs:220-226).
    expect(posted.status(), 'the credential post answers 303').toBe(303);
    expectRustPage(posted, 'the credential post');
    expect(posted.headers()['location']).toBe('/dashboard');
    await expect(page).toHaveURL(/\/dashboard$/);

    // The session the port minted: HttpOnly and SameSite=Lax
    // (star-ui/src/session.rs:229-235).
    const session = (await page.context().cookies()).find((c) => c.name === 'star_session');
    expect(session, 'the port set the star_session cookie').toBeTruthy();
    expect(session!.httpOnly).toBe(true);
    expect(session!.sameSite).toBe('Lax');

    // The claims name the user the DATABASE holds. The port re-reads the role
    // from the row on every request and never trusts the token's own role
    // (star-ui/src/session.rs:106-111), so the claim and the row must agree.
    const claims = decodeJwt(session!.value);
    expect(claims.sub).toBe(TEACHER_ID);
    expect(claims.role).toBe('teacher');
    expect(
      sql(`SELECT id || '|' || email || '|' || role FROM users WHERE id = ${TEACHER_ID}`),
    ).toBe(`${TEACHER_ID}|${TEACHER_EMAIL}|teacher`);

    // RELOAD: the session is the server's, not the client's. A reload of the
    // dashboard is still the dashboard.
    await page.reload();
    await expect(page).toHaveURL(/\/dashboard$/);
    expect(Number(await envUserId(page)), 'the ENV names the teacher').toBe(TEACHER_ID);

    // The page renders the course card the cards API produced
    // (GET /api/v1/dashboard/dashboard_cards).
    const card = page.locator(
      `.ic-DashboardCard:has(a.ic-DashboardCard__link[href="/courses/${COURSE_ID}"])`,
    );
    await expect(card).toBeVisible();

    // The role, read out of the port's own API.
    const cards = await dashboardCards(page);
    const mine = cards.find((c) => c.id === COURSE_ID);
    expect(mine, 'the dashboard cards carry the journey\'s course').toBeTruthy();
    expect(mine!.enrollmentType).toBe('TeacherEnrollment');
    expect(mine!.canManage).toBe(true);

    const me = await page.request.get('/api/v1/auth/me');
    expect(me.status()).toBe(200);
    expectRust(me, 'the current-user answer');
    const meBody = (await me.json()) as { id: number; role: string; email: string };
    expect(meBody.id).toBe(TEACHER_ID);
    expect(meBody.role).toBe('teacher');
    expect(meBody.email).toBe(TEACHER_EMAIL);

    // STORED OUTCOME — and the gap in it.
    //
    // Canvas writes an audit row for every successful login:
    // `Auditors::Authentication.record(pseudonym, "login")`
    // (app/controllers/login/shared.rb:83) lands in `auditor_authentication_records`
    // (app/models/auditors/active_record/authentication_record.rb:25-28).
    // The port has the table (migration/crates/star-db/migrations/0223_canvas_
    // schema_tables_a.sql:402) and no code that writes it — the login stores
    // nothing durable, only the in-process rate-limiter counters
    // (star-auth/src/lib.rs:61-123) and a stateless JWT.
    //
    // The assertion below MEASURES the gap: it is the port's own row count,
    // read back out of the port's own database, not a claim about Canvas.
    const audits = sql(
      `SELECT count(*) FROM auditor_authentication_records WHERE user_id = ${TEACHER_ID}`,
    );
    expect(
      audits,
      'the port writes no login audit row — Canvas writes one ' +
        '(app/controllers/login/shared.rb:83). See the DEVIATION verdict.',
    ).toBe('0');

    // And the login did not stamp the logout time either — Canvas does not
    // stamp it on a login either (User#stamp_logout_time! is called from the
    // logout path, app/controllers/login_controller.rb:83-89 ->
    // app/controllers/application_controller.rb:2961-2965).
    expect(
      sql(`SELECT coalesce(last_logged_out::text, 'NULL') FROM users WHERE id = ${TEACHER_ID}`),
    ).toBe(stampedBefore);

    const wrong = attribution.portOwned().filter((r) => r.backend !== 'rust');
    expect(wrong, 'every request the port owns was answered by the port').toEqual([]);

    record(
      '2. stored outcome',
      'DEVIATION',
      'the credential post is answered by the port and the session names the ' +
        'row the database holds, but the LOGIN writes no row at all: Canvas ' +
        'writes an auditor_authentication_records row (event_type=login) for ' +
        'every successful login (app/controllers/login/shared.rb:83) and the ' +
        'port writes none. The logout half of the journey (step 6) writes ' +
        'the row Canvas writes.',
    );
    record(
      '4. reload',
      'PROVED',
      'after the credential post the dashboard is reloaded and is still the ' +
        'dashboard — the session is the server\'s: the role comes from the ' +
        'users row (star-ui/src/session.rs:106-111) and the token is refused ' +
        'once it is older than users.last_logged_out (star-ui/src/session.rs:120-123)',
    );
  });

  test('3. the same journey as the student — the role is paired', async ({ page }) => {
    await loginViaForm(page, STUDENT_EMAIL);

    // The session names the student's row, not the teacher's.
    const session = (await page.context().cookies()).find((c) => c.name === 'star_session');
    expect(session).toBeTruthy();
    const claims = decodeJwt(session!.value);
    expect(claims.sub).toBe(STUDENT_ID);
    expect(claims.role).toBe('student');
    expect(
      sql(`SELECT id || '|' || email || '|' || role FROM users WHERE id = ${STUDENT_ID}`),
    ).toBe(`${STUDENT_ID}|${STUDENT_EMAIL}|student`);

    // The same dashboard, the same course, a different role: the port's own
    // cards API reports the enrollment type and the management flag
    // (migration/crates/star-dashboard/src/lib.rs:703-711 and :780-781).
    const cards = await dashboardCards(page);
    const mine = cards.find((c) => c.id === COURSE_ID);
    expect(mine, 'the dashboard cards carry the journey\'s course').toBeTruthy();
    expect(mine!.enrollmentType).toBe('StudentEnrollment');
    expect(mine!.canManage).toBe(false);

    const me = await page.request.get('/api/v1/auth/me');
    expect(me.status()).toBe(200);
    expectRust(me, 'the current-user answer');
    const meBody = (await me.json()) as { id: number; role: string };
    expect(meBody.id).toBe(STUDENT_ID);
    expect(meBody.role).toBe('student');

    // A reload keeps the student signed in — the same proof, for the other role.
    await page.reload();
    await expect(page).toHaveURL(/\/dashboard$/);
    expect(Number(await envUserId(page))).toBe(STUDENT_ID);

    record(
      '3. denied role (the paired half)',
      'PROVED',
      'the identical journey, run as the student, produces the student\'s ' +
        'session and the student\'s card (StudentEnrollment, canManage false) ' +
        'out of the port\'s own API and database — the role is the row\'s, ' +
        'not the client\'s',
    );
  });

  test('4. the deleted account — the role Canvas denies is the role the port admits', async ({
    page,
  }) => {
    // The port's own row says the account is deleted.
    expect(sql(`SELECT workflow_state FROM users WHERE id = ${DELETED_ID}`)).toBe('deleted');

    await page.goto('/login?next=/dashboard');
    await page.getByLabel('Email').fill(DELETED_EMAIL);
    await page.getByLabel('Password').fill(PASSWORD);

    const [posted] = await Promise.all([
      page.waitForResponse(
        (r) => r.url().endsWith('/login/canvas') && r.request().method() === 'POST',
      ),
      page.getByRole('button', { name: 'Log In' }).click(),
    ]);

    // WHAT CANVAS DOES: the login is REFUSED. `login_assertions_for_user`
    // returns nil for an unavailable (deleted) user
    // (app/models/pseudonym.rb:379) and `User#unavailable?` is `deleted?`
    // (app/models/user.rb:1238-1240), so
    // app/controllers/login/canvas_controller.rb:150-153 answers
    // "That user account has been deleted.  Please contact your system
    // administrator to have your account re-activated." with a 400.
    //
    // WHAT THE PORT DOES: the credential post is ACCEPTED. The lookup is
    // `SELECT id, password_hash, role FROM users WHERE email = $1`
    // (migration/crates/star-ui/src/handlers/login.rs:166) — no
    // `workflow_state` filter — so a deleted account signs in.
    //
    // The assertion below is the PORT's behaviour, deliberately: it is the
    // characterisation that makes the deviation measurable, and it is the
    // assertion that will flip when the port is fixed. The Canvas expectation
    // is pinned above and in the verdict below.
    expect(posted.status(), 'the port admits the deleted account').toBe(303);
    await expect(page).toHaveURL(/\/dashboard$/);
    expect(Number(await envUserId(page)), 'the deleted account is signed in').toBe(DELETED_ID);

    record(
      '3. denied role (the deleted account)',
      'DEVIATION',
      'Canvas REFUSES a deleted account at login (app/controllers/login/' +
        'canvas_controller.rb:150-153 -> app/models/pseudonym.rb:379 -> ' +
        'app/models/user.rb:1238-1240, answer 400 + "That user account has ' +
        'been deleted. Please contact your system administrator to have your ' +
        'account re-activated."). The port admits it: ' +
        'star-ui/src/handlers/login.rs:166 and star-auth/src/lib.rs:612-613 ' +
        'SELECT the user by email with no workflow_state filter. The same ' +
        'hole is on the API login (POST /api/v1/auth/login).',
    );
  });

  test('5. the error states: the wrong password, the unknown email, the missing CSRF and the locked account', async ({
    page,
  }) => {
    await page.goto('/login');
    await expect(page.locator('#login_form')).toBeVisible();
    const csrf = await csrfToken(page);

    // (a) THE WRONG PASSWORD.
    //
    // Canvas answers the credential post with 400 and re-renders the login
    // page carrying "Please verify your username or password and try again."
    // (app/controllers/login/canvas_controller.rb:172 -> :184-211
    // `unsuccessful_login` -> `render :new, status: :bad_request` ->
    // app/views/login/canvas/new.html.erb).
    //
    // The port answers 401 and re-renders the same page with its own wording
    // (star-ui/src/handlers/login.rs:198-201). The status AND the body differ.
    const wrong = await page.request.post('/login/canvas', {
      form: { email: BAD_PASS_EMAIL, password: 'not-the-password', _csrf: csrf, next: '/dashboard' },
    });
    expect(wrong.status(), 'the port answers 401 for a wrong password').toBe(401);
    expect(await wrong.text()).toContain('Invalid email or password.');

    // (b) THE UNKNOWN EMAIL answers exactly the same — no enumeration leak.
    // Canvas answers it the same way (the same branch:
    // app/controllers/login/canvas_controller.rb:167-173).
    const unknown = await page.request.post('/login/canvas', {
      form: { email: UNKNOWN_EMAIL, password: 'not-the-password', _csrf: csrf, next: '/dashboard' },
    });
    expect(unknown.status()).toBe(401);
    expect(await unknown.text()).toContain('Invalid email or password.');

    // (c) THE CSRF PAIR.
    //
    // Canvas re-renders the login page with "Invalid Authenticity Token" and
    // a 400 (app/controllers/login/canvas_controller.rb:57-63 -> :184-211).
    //
    // The port has TWO answers, and neither is Canvas':
    //
    //   c1. the `_csrf` FIELD MISSING — `LoginForm._csrf` is a required field
    //       (star-ui/src/handlers/login.rs:83), so the form decoder refuses the
    //       body before the handler runs: 422, with axum's rejection body.
    //   c2. the `_csrf` TOKEN MISMATCHED — the handler's own answer: 403 with
    //       the bare body "<h1>403 Forbidden</h1><p>Invalid or missing CSRF
    //       token.</p>" (star-ui/src/handlers/login.rs:134-141).
    const noCsrf = await page.request.post('/login/canvas', {
      form: { email: TEACHER_EMAIL, password: PASSWORD, next: '/dashboard' },
    });
    expect(noCsrf.status(), 'the port answers 422 when the CSRF field is missing').toBe(422);

    const badCsrf = await page.request.post('/login/canvas', {
      form: {
        email: TEACHER_EMAIL,
        password: PASSWORD,
        _csrf: 'not-the-token',
        next: '/dashboard',
      },
    });
    expect(badCsrf.status(), 'the port answers 403 when the CSRF token mismatches').toBe(403);
    expect(await badCsrf.text()).toContain('Invalid or missing CSRF token.');

    // (d) THE LOCKED ACCOUNT.
    //
    // Canvas refuses the attempt AFTER `maximum_login_attempts` (default 10,
    // lib/canvas/security/password_policy.rb:28) failures:
    // `allow_login_attempt?` returns `total < max_attempts`
    // (lib/canvas/security/login_registry.rb:114), so attempts 1..10 are
    // answered with the ordinary refusal and the ELEVENTH is the refusal
    // "Too many failed login attempts. Please try again later or contact
    // your system administrator." with a 400
    // (app/controllers/login/canvas_controller.rb:138-141).
    //
    // The port counts the same ten (star-auth/src/lib.rs:108-112) and refuses
    // the eleventh too (star-ui/src/handlers/login.rs:148-163) — but with a
    // 403, different wording, and a 30-minute lock where Canvas' counter
    // expires after 5 minutes (login_registry.rb:144).
    for (let attempt = 1; attempt <= 10; attempt += 1) {
      const failed = await page.request.post('/login/canvas', {
        form: { email: LOCKOUT_EMAIL, password: 'not-the-password', _csrf: csrf, next: '/dashboard' },
      });
      expect(failed.status(), `attempt ${attempt} is still the ordinary refusal`).toBe(401);
    }
    const locked = await page.request.post('/login/canvas', {
      form: { email: LOCKOUT_EMAIL, password: 'not-the-password', _csrf: csrf, next: '/dashboard' },
    });
    expect(locked.status(), 'the eleventh attempt is the lockout').toBe(403);
    expect(await locked.text()).toContain('Too many failed login attempts. Please try again later.');

    // Canvas never lets the failure stand silent: it warns as the limit
    // approaches ("After %{attempts} more attempt(s), your account will be
    // locked.", app/controllers/login/canvas_controller.rb:125-133, with the
    // thresholds from login_registry.rb:43-47). The port's message is the
    // same on every failure, with no warning.
    expect(await wrong.text()).not.toContain('more attempt');

    record(
      '7. error states',
      'DEVIATION',
      'the failure PATHS are the port\'s own and none of them leaks an ' +
        'account (a wrong password and an unknown email answer identically, ' +
        'as Canvas does). The STATUS and the BODY differ from Canvas on ' +
        'every failure: Canvas answers 400 and re-renders the login page ' +
        '(app/controllers/login/canvas_controller.rb:184-211), the port answers ' +
        '401 for bad credentials (star-ui/src/handlers/login.rs:201), 422 when ' +
        'the _csrf field is missing and 403 when it mismatches (…:136), and ' +
        '403 for the lockout (…:162); ' +
        'Canvas\'s wording is "Please verify your username or password and ' +
        'try again.", "Invalid Authenticity Token" and "Too many failed ' +
        'login attempts. Please try again later or contact your system ' +
        'administrator." The port warns nothing as the limit approaches, and ' +
        'holds the lock for 30 minutes where Canvas\' counter expires after ' +
        '5 (login_registry.rb:144).',
    );
  });

  test('6. the logout writes the row Canvas writes', async ({ page }) => {
    await loginViaForm(page, TEACHER_EMAIL);

    const session = (await page.context().cookies()).find((c) => c.name === 'star_session');
    expect(session).toBeTruthy();
    const token = session!.value;

    // The logout button lives inside form[action="/logout"] with the hidden
    // `_method=delete` + `_csrf` fields — Canvas' own shape, `form_tag
    // logout_path, method: :delete` (app/views/login/logout_confirm.html.erb:39)
    // over `delete "logout" => "login#destroy"` (config/routes.rb:930).
    const logoutForm = page.locator('form[action="/logout"]');
    await expect(logoutForm).toBeVisible();
    await expect(logoutForm.locator('input[name="_method"][value="delete"]')).toHaveCount(1);

    // The port compares the token's issue time with the logout stamp in WHOLE
    // seconds — it derives the issue time from `exp` (star-ui/src/session.rs:120)
    // and compares it with `last_logged_out.timestamp()` (:121) — so the stamp
    // has to fall in a LATER second than the token for the rule to bite. The
    // stamp is a fixed value (the moment of the logout), so waiting for the
    // clock to advance cannot move it: the LOGIN has to be spaced out from the
    // logout instead. A second and a bit is enough, and it makes the
    // comparison a fact about the row rather than a race with the clock.
    const issuedAt = decodeJwt(token).exp - 7 * 24 * 60 * 60;
    await page.waitForTimeout(1200);

    await page.locator('#global_nav_logout_link').click();
    await expect(page).toHaveURL(/\/login\/?$/);

    // STORED OUTCOME — the row Canvas writes.
    //
    // Canvas stamps the logout time on the user row: `stamp_logout_time!`
    // (app/models/user.rb:3856-3858) does
    // `User.where(id: self).update_all(last_logged_out: Time.zone.now)`, and
    // the logout path calls it (app/controllers/login_controller.rb:83-89 ->
    // app/controllers/application_controller.rb:2961-2965
    // `logout_current_user`).
    //
    // The port stamps the same column (star-ui/src/handlers/login.rs:252).
    const stamped = sql(
      `SELECT count(*) FROM users WHERE id = ${TEACHER_ID} AND last_logged_out IS NOT NULL`,
    );
    expect(stamped, 'the logout stamped users.last_logged_out').toBe('1');

    // The stamp is what kills the session, not the browser dropping the
    // cookie: put the token back and it is still refused. The port refuses a
    // token minted before the stamp (star-ui/src/session.rs:120-123), the
    // same rule Canvas applies
    // (lib/authentication_methods.rb:209-220 — "Invalidating session: Session
    // created before user logged out.").
    //
    // The precondition is read back out of the row, so the refusal below is a
    // fact about the database and not a hope about the clock: the stamp's
    // second must be later than the token's issue second.
    const stampedSecond = Number(
      sql(
        `SELECT floor(extract(epoch from last_logged_out))::bigint ` +
          `FROM users WHERE id = ${TEACHER_ID}`,
      ),
    );
    expect(
      stampedSecond,
      'the logout stamp must land in a later second than the token, or the ' +
        "port's own comparison cannot bite",
    ).toBeGreaterThan(issuedAt);

    await page.context().addCookies([
      { name: 'star_session', value: token, url: PILOT_BASE_URL, httpOnly: true, sameSite: 'Lax' },
    ]);
    await page.goto('/dashboard');
    await expect(page).toHaveURL(/\/login\?next=/);

    record(
      '2. stored outcome (the logout half)',
      'PROVED',
      'the logout wrote users.last_logged_out — the row Canvas writes ' +
        '(app/models/user.rb:3856-3858) — and the stamp, not the client, is ' +
        'what ends the session: the token put back into the jar is still ' +
        'refused (star-ui/src/session.rs:120-123, Canvas ' +
        'lib/authentication_methods.rb:209-220)',
    );
  });

  test('7. the locale changes nothing', async ({ page }) => {
    // Canvas picks the locale per request: `around_action :set_locale`
    // (app/controllers/application_controller.rb:62) over
    // `infer_locale` (lib/locale_selection.rb:21-61), which reads the
    // course, the user's `locale`, the session's `locale`, the account
    // default and then the browser's `Accept-Language`; a request may also
    // set it directly with `?session_locale=` (application_controller.rb:
    //1155-1159). The page's strings, its dates and its numbers then follow
    // that locale.
    //
    // The port has no locale machinery at all: there is no `locale` in
    // star-ui or star-api, no `Accept-Language` is read, and `window.ENV`
    // carries none of the locale keys Canvas sets
    // (application_controller.rb:416-431: LOCALES, BIGEASY_LOCALE,
    // FULLCALENDAR_LOCALE, MOMENT_LOCALE, LOCALE_TRANSLATION_FILE).
    //
    // So the honest verdict here is NOT PROVABLE: the port cannot change the
    // page by locale. What the journey CAN do is measure the gap, and does.
    const english = await page.request.get('/login');
    expect(english.status()).toBe(200);
    expectRust(english, 'the login page');

    const byParam = await page.request.get('/login?session_locale=fr');
    expect(byParam.status()).toBe(200);
    expectRust(byParam, 'the login page with a locale');

    const byHeader = await page.request.get('/login', {
      headers: { 'Accept-Language': 'fr' },
    });
    expect(byHeader.status()).toBe(200);

    // The CSRF token is the only thing that differs between two renders of
    // the same page, so it is stripped before the bodies are compared.
    const strip = (body: string) => body.replace(/name="_csrf" value="[^"]*"/, 'name="_csrf" value=""');

    expect(
      strip(await byParam.text()),
      '?session_locale=fr changed nothing on the page',
    ).toBe(strip(await english.text()));
    expect(
      strip(await byHeader.text()),
      'Accept-Language: fr changed nothing on the page',
    ).toBe(strip(await english.text()));

    // Canvas' ENV names the locale; the port's does not.
    const body = await english.text();
    expect(body, 'the port\'s ENV carries no locale key').not.toContain('LOCALES');
    expect(body).not.toContain('LOCALE_TRANSLATION_FILE');

    // And the port never writes a locale onto the row either.
    expect(sql(`SELECT coalesce(locale, 'NULL') FROM users WHERE id = ${TEACHER_ID}`)).toBe('NULL');
    expect(
      sql(`SELECT coalesce(effective_locale, 'NULL') FROM users WHERE id = ${TEACHER_ID}`),
    ).toBe('en');

    record(
      '6. localization',
      'NOT PROVABLE',
      'the port has no locale machinery: ?session_locale=fr and ' +
        'Accept-Language: fr leave the page byte-identical, window.ENV carries ' +
        'none of Canvas\' locale keys (application_controller.rb:416-431), and ' +
        'no date, number or string is localized. Canvas resolves the locale ' +
        'per request (application_controller.rb:62 and :1155-1159 -> ' +
        'lib/locale_selection.rb:21-61) and localizes the page with it, so ' +
        'this point cannot be proved for any journey until the port grows ' +
        'one. The journey measures the gap instead of skipping it.',
    );
  });

  test('8. backend attribution: the port answered and the fallback never did', async ({
    page,
  }) => {
    const attribution = new BackendAttribution(page);

    // Drive the whole journey once more, so the attribution covers the page,
    // the credential post, the dashboard's own probes and the logout.
    await loginViaForm(page, TEACHER_EMAIL);
    await page.reload();
    await page.locator('#global_nav_logout_link').click();
    await expect(page).toHaveURL(/\/login\/?$/);

    // Every request the edge decides for the port was answered by the port.
    const portOwned = attribution.portOwned();
    expect(portOwned.length, 'no request the port owns was recorded').toBeGreaterThan(0);
    const wrong = portOwned.filter((r) => r.backend !== 'rust');
    expect(
      wrong,
      'every request the port owns must be answered by the port ' +
        `(${BACKEND_HEADER}: rust)`,
    ).toEqual([]);

    // The fallback was consulted for no request the port owns. The hit log is
    // shared with the other journeys in the job, so the rule is the pilot's
    // OWN allowlist, not a list of this journey's paths.
    const leaked = stubHits().filter((hit) => edgeDecidesRust(hit.method, hit.path));
    expect(
      leaked,
      'the fallback answered a request the port owns: the allowlist and the ' +
        'hit log disagree',
    ).toEqual([]);

    // The attribution is discriminating rather than a constant: a path that is
    // deliberately NOT on the allowlist IS decided for Canvas, forwarded to
    // the fallback and stamped `canvas`.
    const before = stubHits().filter((h) => h.path === CONTROL_PATH).length;
    const control = await page.request.get(CONTROL_PATH);
    expect(control.status()).toBe(200);
    expect(control.headers()[BACKEND_HEADER]).toBe('canvas');
    expect(control.headers()[UPSTREAM_MARKER]).toBe('the-upstream-answered-this');
    const after = stubHits().filter((h) => h.path === CONTROL_PATH).length;
    expect(after - before, 'the control probe must reach the fallback exactly once').toBe(1);

    record(
      '1. network attribution (the whole journey)',
      'PROVED',
      'every request the edge decides for the port was answered by the port ' +
        `(${BACKEND_HEADER}: rust), the fallback's hit log holds no request ` +
        'the port owns, and the control path — deliberately off the ' +
        'allowlist — reached the fallback exactly once and came back stamped ' +
        'canvas',
    );
  });
});
