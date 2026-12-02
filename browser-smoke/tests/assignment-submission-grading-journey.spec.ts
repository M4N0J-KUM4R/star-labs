import { test, expect, type Page, type APIResponse, type Response } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';

// The matched teacher/student journey (docs/migration-completion-handoff.md
// §5, "Browser parity"): teacher creates assignment -> student uploads and
// submits -> teacher posts grade -> student reloads and sees it.
//
// Three things are asserted on every step, and they are the three the pilot
// needs:
//
//   * BACKEND ATTRIBUTION — the port's front edge stamps `x-star-edge-backend`
//     on every answer in a pilot posture, so this spec can say which backend
//     answered each request instead of guessing from the body. The spec drives
//     the port in the `rails-default` posture (Rails by default, Rust for the
//     allowlist), which is the posture `docs/production-cutover.md` ships.
//   * AUTHORIZATION — each step runs as the actor it should, and a denial is
//     asserted to be a denial (a real 403 error page, no teacher controls, no
//     course-name leak), never an empty page that happens to pass.
//   * STORED RESULTS — every write the journey makes is read back out of
//     PostgreSQL and compared, so a page that renders a value it never stored
//     fails the test.
//
// Credentials and sentinel ids are defined LOCALLY (they belong to
// browser-smoke/fixtures/seed-journey.sql, not to helpers.ts / seed.sql): that
// fragment owns its own accounts, users, course and enrollments, so it must
// not depend on seed.sql's rows — the workflow applies seed*.sql in glob order
// and seed-journey.sql runs before seed.sql. The login flow is the same real
// form flow helpers.ts drives.

const TEACHER_EMAIL = 'journey-teacher@test.local';
const STUDENT_EMAIL = 'journey-student@test.local';
const OUTSIDER_EMAIL = 'journey-outsider@test.local';
const PASSWORD = 'SmokeTest-123!';

const COURSE_ID = 997101; // "Journey Parity Course" — tenant A
const COURSE_NAME = 'Journey Parity Course';
const GROUP_ID = 997021; // "Journey Essays"
const TEACHER_ID = 997011;
const STUDENT_ID = 997012;
const OUTSIDER_ID = 997013;

const ASSIGNMENT_TITLE = 'Journey Parity Essay';
const ASSIGNMENT_POINTS = 25;
const GRADE_SCORE = 21.5;
const GRADE_COMMENT = 'Journey grade comment for the upload.';
const UPLOAD_FILENAME = 'journey-upload.txt';
const UPLOAD_DISPLAY_NAME = 'Journey Upload';
const UPLOAD_SIZE = 42;

// The pilot instance: the same real binary, started in the pilot posture so
// every answer carries the attribution header. The spec REFUSES to run
// without it — a journey that cannot say which backend answered proves
// nothing, and a silent fallback to the default posture would hide that.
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
// Backend attribution
// ---------------------------------------------------------------------------

/** The header the edge stamps on every answer in a pilot posture. */
const BACKEND_HEADER = 'x-star-edge-backend';

/** The marker the stub fallback answers with (see edge/stub_canvas.py). */
const UPSTREAM_MARKER = 'x-upstream-marker';

// ---------------------------------------------------------------------------
// The pilot's allowlist
// ---------------------------------------------------------------------------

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

/**
 * Parse the allowlist exactly as the edge does: entries separated by commas
 * or newlines, each one `METHOD /path`, a `{name}` segment standing for
 * exactly one non-empty segment, and the segment counts equal.
 */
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

/**
 * Whether a path is one the journey itself drives.
 *
 * The shell's own assets (the stylesheet, the Vite bundle, the Canvas sheets,
 * the fonts and images those sheets reference) and its client-side route-data
 * probe are NOT journey requests: the port answers the assets, and it 404s the
 * route-data probe — the same answer it gives in the historical posture, so
 * the pilot posture does not change the behaviour of a path the port does not
 * own. Everything else the journey touches is listed here explicitly.
 */
function isJourneyPath(path: string): boolean {
  // The Svelte shell's client-side route-data probe.
  if (path.endsWith('/__data.json')) return false;
  // The shell's assets.
  if (path.startsWith('/static/')) return false;
  if (path.startsWith('/_app/')) return false;
  if (path.startsWith('/canvas/')) return false;
  if (path.startsWith('/favicon.')) return false;
  // The Canvas layer the port vendors: the fonts and the images the compiled
  // sheets reference (migration/ui/static, embedded by star-ui's build.rs).
  if (path.startsWith('/fonts/')) return false;
  if (path.startsWith('/images/')) return false;

  const course = `/courses/${COURSE_ID}`;
  const api = `/api/v1/courses/${COURSE_ID}`;

  if (
    path === '/dashboard' ||
    path === '/login' ||
    path === '/login/canvas' ||
    path === '/logout' ||
    path === course ||
    path === `${course}/assignments` ||
    path === `${course}/assignments/new` ||
    path === `${course}/grades` ||
    path === `${course}/gradebook` ||
    path === `${course}/gradebook.csv` ||
    path === `${course}/gradebook/speed_grader` ||
    path === `${course}/gradebook/update_submission`
  ) {
    return true;
  }
  if (new RegExp(`^${course}/assignments/\\d+$`).test(path)) return true;
  if (new RegExp(`^${course}/assignments/\\d+/submissions$`).test(path)) return true;
  if (new RegExp(`^${api}/assignments(/\\d+)?$`).test(path)) return true;
  if (new RegExp(`^${api}/assignments/\\d+/submissions(/997012)?$`).test(path)) return true;
  if (new RegExp(`^${api}/assignments/\\d+/submissions/997012/files$`).test(path)) return true;
  return false;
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

  /** The journey's own answers. */
  journey(): Attributed[] {
    return this.responses.filter((r) => isJourneyPath(r.path));
  }

  /** Assert every journey answer was decided for and served by the port. */
  expectAllRust(what: string): void {
    const journey = this.journey();
    expect(journey.length, `${what}: no journey request was recorded`).toBeGreaterThan(0);
    const wrong = journey.filter((r) => r.backend !== 'rust');
    expect(
      wrong,
      `${what}: every journey request must be answered by the port ` +
        `(${BACKEND_HEADER}: rust)`,
    ).toEqual([]);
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

/** The assignment the journey created, read back out of the database. */
function currentAssignmentId(): number {
  const id = sql(
    `SELECT id FROM assignments WHERE course_id = ${COURSE_ID} ` +
      `AND title = '${ASSIGNMENT_TITLE}' ORDER BY id DESC LIMIT 1`,
  );
  if (!id) {
    throw new Error(
      'the assignment the journey created is not in the database: ' +
        'the teacher step did not store it',
    );
  }
  return Number(id);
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

// ---------------------------------------------------------------------------
// Verdicts — what passed, what is blocked, and why
// ---------------------------------------------------------------------------

type Verdict = { step: string; verdict: 'PASS' | 'BLOCKED'; detail: string };

const verdicts: Verdict[] = [];

function pass(step: string, detail: string): void {
  verdicts.push({ step, verdict: 'PASS', detail });
}

function blocked(step: string, detail: string): void {
  verdicts.push({ step, verdict: 'BLOCKED', detail });
}

/**
 * Write the verdict list next to the Playwright artifacts, so the gap list is
 * a file the owner can read and diff, not only a red test. Deliberately
 * without a timestamp: the file is meant to be comparable between runs.
 */
function writeVerdicts(): void {
  const file = join('test-results', 'journey-verdicts.json');
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(
    file,
    `${JSON.stringify({ spec: 'assignment-submission-grading-journey', verdicts }, null, 2)}\n`,
  );
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/**
 * Log in through the real form flow. Entering via /dashboard (instead of
 * /login directly) makes the redirect chain populate the hidden `next`
 * field, so a successful POST always lands back on /dashboard.
 */
async function login(page: Page, email: string): Promise<void> {
  await page.goto('/dashboard');
  await expect(page).toHaveURL(/\/login\?next=/);
  await expect(page.locator('#login_form')).toBeVisible();

  await page.getByLabel('Email').fill(email);
  await page.getByLabel('Password').fill(PASSWORD);
  await page.getByRole('button', { name: 'Log In' }).click();

  await expect(page).toHaveURL(/\/dashboard$/);
}

/** The CSRF cookie the port's session bridge demands on an unsafe API call. */
async function csrfToken(page: Page): Promise<string> {
  const cookies = await page.context().cookies();
  const csrf = cookies.find((cookie) => cookie.name === 'star_csrf');
  if (!csrf) {
    throw new Error(
      'the star_csrf cookie is missing: the port requires the CSRF ' +
        'double-submit on an unsafe API request made with a session cookie',
    );
  }
  return csrf.value;
}

/**
 * The student's upload, driven the way the browser's own code drives the API:
 * the session cookie, the CSRF double-submit and the same-origin claim, all
 * from the page's own session. No route interception, no mocked API.
 */
async function uploadSubmissionAttachment(
  page: Page,
  assignmentId: number,
): Promise<APIResponse> {
  const token = await csrfToken(page);
  return page.request.post(
    `/api/v1/courses/${COURSE_ID}/assignments/${assignmentId}/submissions/${STUDENT_ID}/files`,
    {
      headers: {
        'x-csrf-token': token,
        // The session bridge only accepts a cookie-authenticated API request
        // that claims this host (star-ui/src/session_bridge.rs).
        origin: PILOT_BASE_URL!,
      },
      data: {
        filename: UPLOAD_FILENAME,
        display_name: UPLOAD_DISPLAY_NAME,
        content_type: 'text/plain',
        size: UPLOAD_SIZE,
        submit_assignment: true,
      },
    },
  );
}

// The journey is ordered: each step needs what the previous one stored. A
// failure skips the rest of the group, so the BLOCKED step is LAST — nothing
// that could be proven is hidden behind it.
test.describe.configure({ mode: 'serial' });

test.describe('journey: teacher creates -> student uploads and submits -> teacher grades -> student reloads', () => {
  test.afterAll(async () => {
    writeVerdicts();
  });

  test('1. the teacher creates the assignment through the real form', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    await login(page, TEACHER_EMAIL);

    // AUTHORIZATION: the teacher is the actor who may create an assignment.
    const form = await page.goto(`/courses/${COURSE_ID}/assignments/new`);
    expectRustPage(form, 'the new-assignment form');
    await expect(page.locator('#assignment_edit_form')).toBeVisible();

    await page.locator('#assignment_name').fill(ASSIGNMENT_TITLE);
    await page.locator('#assignment_description').fill('Created by the browser journey.');
    await page.locator('#assignment_points').fill(String(ASSIGNMENT_POINTS));
    await page.locator('#assignment_due_date').fill('2026-12-20');
    await page.locator('#assignment_due_time').fill('23:59');
    await page.locator('#assignment_group').selectOption(String(GROUP_ID));
    await page.locator('#assignment_published').check();
    await page.locator('#assignment_form_submit').click();

    await expect(page).toHaveURL(new RegExp(`/courses/${COURSE_ID}/assignments$`));

    // The assignment is in the index, published, in its group.
    const row = page.locator('.ig-row', { hasText: ASSIGNMENT_TITLE });
    await expect(row).toBeVisible();
    await expect(row.locator('.publish-state-published')).toHaveText('Published');

    // STORED RESULT: the row the page rendered is the row the database holds.
    const stored = sql(
      `SELECT points_possible || '|' || workflow_state || '|' || assignment_group_id ` +
        `FROM assignments WHERE course_id = ${COURSE_ID} AND title = '${ASSIGNMENT_TITLE}'`,
    );
    expect(stored, 'the assignment is not in the database').not.toBe('');
    const [points, state, group] = stored.split('|');
    expect(Number(points)).toBe(ASSIGNMENT_POINTS);
    expect(state).toBe('published');
    expect(Number(group)).toBe(GROUP_ID);

    // BACKEND ATTRIBUTION: every request of this step was answered by the port.
    attribution.expectAllRust('teacher creates the assignment');

    pass(
      'teacher creates the assignment',
      `stored as points ${points}, workflow_state ${state}, group ${group}`,
    );
  });

  test('2. the student sees the assignment, uploads the file and submits it', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    const assignmentId = currentAssignmentId();
    await login(page, STUDENT_EMAIL);

    // The student sees the published assignment in the index.
    const index = await page.goto(`/courses/${COURSE_ID}/assignments`);
    expectRustPage(index, 'the student assignments index');
    await expect(page.locator('.ig-title', { hasText: ASSIGNMENT_TITLE })).toBeVisible();

    // AUTHORIZATION: the student gets the submit form and NOT the teacher's
    // read-only submissions table.
    const show = await page.goto(`/courses/${COURSE_ID}/assignments/${assignmentId}`);
    expectRustPage(show, 'the student assignment page');
    await expect(page.locator('.submission-pill')).toContainText('Not Submitted');
    await expect(page.locator('#submit_assignment')).toBeVisible();
    await expect(page.locator('#submissions_table')).toHaveCount(0);

    // The upload, from the browser's own session.
    const upload = await uploadSubmissionAttachment(page, assignmentId);
    expectRust(upload, 'the submission upload');
    expect(upload.status(), 'the upload must be created').toBe(201);
    const uploaded = (await upload.json()) as { filename?: string };
    expect(uploaded.filename).toBe(UPLOAD_FILENAME);

    // The write is visible in the browser: reload and the pill flips.
    await page.reload();
    await expect(page.locator('.submission-pill')).toContainText('Submitted');

    // STORED RESULT: the attachment and the submission are in the database.
    const stored = sql(
      `SELECT sf.filename || '|' || sf.content_type || '|' || sf.size || '|' || ` +
        `s.submission_type || '|' || s.workflow_state ` +
        `FROM submission_files sf ` +
        `JOIN submissions s ON s.id = sf.submission_id ` +
        `WHERE sf.submission_id = (SELECT id FROM submissions ` +
        `WHERE assignment_id = ${assignmentId} AND user_id = ${STUDENT_ID})`,
    );
    expect(stored, 'the attachment is not in the database').not.toBe('');
    const [filename, contentType, size, submissionType, workflowState] = stored.split('|');
    expect(filename).toBe(UPLOAD_FILENAME);
    expect(contentType).toBe('text/plain');
    expect(Number(size)).toBe(UPLOAD_SIZE);
    expect(submissionType).toBe('online_upload');
    expect(workflowState).toBe('submitted');

    attribution.expectAllRust('student uploads and submits');

    pass(
      'student uploads and submits',
      `attachment ${filename} (${contentType}, ${size} bytes) stored; submission ${submissionType}/${workflowState}`,
    );
  });

  test('3. the teacher posts the grade in the SpeedGrader', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    const assignmentId = currentAssignmentId();
    await login(page, TEACHER_EMAIL);

    const speedgrader = await page.goto(
      `/courses/${COURSE_ID}/gradebook/speed_grader?assignment_id=${assignmentId}`,
    );
    expectRustPage(speedgrader, 'the SpeedGrader');
    await expect(page.locator('#speedgrader')).toBeVisible();

    // The student with the uploaded submission is in the grading queue.
    const row = page.locator(
      `.speedgrader-student-row[data-user-id="${STUDENT_ID}"] a:has-text("Journey Smoke Student")`,
    );
    await expect(row).toBeVisible();
    await expect(row.locator('.pill-submitted')).toHaveText('Submitted');
    await expect(page.locator('#speedgrader_current_score')).toHaveText('–');

    await page.locator('#speedgrader_score').fill(String(GRADE_SCORE));
    await page.locator('#speedgrader_comment').fill(GRADE_COMMENT);
    await page.locator('#speedgrader_submit').click();

    await expect(page).toHaveURL(
      new RegExp(
        `/courses/${COURSE_ID}/gradebook/speed_grader\\?assignment_id=${assignmentId}.*&graded=1$`,
      ),
    );
    await expect(page.locator('.ic-flash.success')).toContainText('Grade saved.');

    // The score survives a reload (a fresh GET, no client-side state).
    await page.reload();
    await expect(page.locator('#speedgrader_current_score')).toHaveText(
      `${GRADE_SCORE} / ${ASSIGNMENT_POINTS}`,
    );
    await expect(page.locator('#speedgrader_comments')).toContainText(GRADE_COMMENT);

    // STORED RESULT: the grade is in the database, with the teacher as grader.
    const stored = sql(
      `SELECT score || '|' || workflow_state || '|' || grader_id FROM submissions ` +
        `WHERE assignment_id = ${assignmentId} AND user_id = ${STUDENT_ID}`,
    );
    expect(stored, 'the grade is not in the database').not.toBe('');
    const [score, workflowState, graderId] = stored.split('|');
    expect(Number(score)).toBe(GRADE_SCORE);
    expect(workflowState).toBe('graded');
    expect(Number(graderId)).toBe(TEACHER_ID);

    attribution.expectAllRust('teacher posts the grade');

    pass(
      'teacher posts the grade',
      `score ${score} stored, workflow_state ${workflowState}, grader ${graderId}`,
    );
  });

  test('4. the student reloads and sees the grade', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    const assignmentId = currentAssignmentId();
    await login(page, STUDENT_EMAIL);

    const grades = await page.goto(`/courses/${COURSE_ID}/grades`);
    expectRustPage(grades, 'the student grades page');
    await expect(page.locator('#grades_summary')).toBeVisible();

    const row = page.locator('#grades_summary .student_assignment', {
      hasText: ASSIGNMENT_TITLE,
    });
    await expect(row).toBeVisible();
    await expect(row.locator('td.assignment_score')).toContainText(
      `${GRADE_SCORE} / ${ASSIGNMENT_POINTS}`,
    );
    await expect(page.locator('#final_grade_percent')).toContainText('86%');

    // AUTHORIZATION: the student gets no teacher chrome on the grades page.
    await expect(page.locator('#view_gradebook_link')).toHaveCount(0);

    // STORED RESULT: the number the page rendered is the number in the database.
    const stored = sql(
      `SELECT score FROM submissions WHERE assignment_id = ${assignmentId} ` +
        `AND user_id = ${STUDENT_ID}`,
    );
    expect(Number(stored)).toBe(GRADE_SCORE);

    attribution.expectAllRust('student reloads and sees the grade');

    pass(
      'student reloads and sees the grade',
      `the page shows ${GRADE_SCORE} / ${ASSIGNMENT_POINTS}; the database holds ${stored}`,
    );
  });

  test('5. the student cannot reach the teacher grading controls', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    await login(page, STUDENT_EMAIL);

    // Each denial is a REAL denial: a 403 with the error page, and none of the
    // controls the teacher has. An empty page that happens to pass is not a
    // denial.
    const speedgrader = await page.goto(`/courses/${COURSE_ID}/gradebook/speed_grader`);
    expect(speedgrader?.status(), 'the SpeedGrader must be forbidden').toBe(403);
    await expect(page.locator('.ic-Error__code')).toHaveText('403');
    await expect(page.locator('#speedgrader')).toHaveCount(0);

    const grid = await page.goto(`/courses/${COURSE_ID}/gradebook`);
    expect(grid?.status(), 'the gradebook grid must be forbidden').toBe(403);
    await expect(page.locator('.ic-Error__code')).toHaveText('403');
    await expect(page.locator('#gradebook_grid')).toHaveCount(0);

    const csv = await page.goto(`/courses/${COURSE_ID}/gradebook.csv`);
    expect(csv?.status(), 'the gradebook CSV must be forbidden').toBe(403);

    // The denial leaks nothing about the course or the grade.
    const body = await page.content();
    expect(body).not.toContain(COURSE_NAME);
    expect(body).not.toContain(GRADE_COMMENT);

    attribution.expectAllRust('the student is denied the grading controls');

    pass(
      'the student cannot reach the teacher grading controls',
      'SpeedGrader, gradebook grid and gradebook CSV all answer 403 with no teacher controls and no course-name leak',
    );
  });

  test('6. a user from another tenant cannot see the course or its submissions', async ({ page }) => {
    const attribution = new BackendAttribution(page);
    const assignmentId = currentAssignmentId();
    await login(page, OUTSIDER_EMAIL);

    // The outsider is a real, logged-in user in another tenant: the denial is
    // an authorization decision, not an authentication failure. The fixture
    // says why: the outsider holds no enrollment in this course.
    const enrollments = sql(
      `SELECT count(*) FROM enrollments WHERE course_id = ${COURSE_ID} ` +
        `AND user_id = ${OUTSIDER_ID}`,
    );
    expect(Number(enrollments), 'the outsider must hold no enrollment').toBe(0);

    const course = await page.goto(`/courses/${COURSE_ID}`);
    expect(course?.status(), 'the course must be forbidden').toBe(403);
    await expect(page.locator('.ic-Error__code')).toHaveText('403');
    await expect(page.locator('#course_home_content')).toHaveCount(0);

    const index = await page.goto(`/courses/${COURSE_ID}/assignments`);
    expect(index?.status(), 'the assignments index must be forbidden').toBe(403);
    await expect(page.locator('.ig-title')).toHaveCount(0);

    // The API refuses too: no submission, no score, no attachment, no comment.
    const api = await page.request.get(
      `/api/v1/courses/${COURSE_ID}/assignments/${assignmentId}/submissions/${STUDENT_ID}`,
    );
    expect(api.status(), 'the submission API must be forbidden').toBe(403);
    const apiBody = await api.text();
    expect(apiBody).not.toContain(UPLOAD_FILENAME);
    expect(apiBody).not.toContain(GRADE_COMMENT);
    expect(apiBody).not.toContain(String(GRADE_SCORE));

    // Nothing about the course leaks through the denial pages either.
    const body = await page.content();
    expect(body).not.toContain(COURSE_NAME);
    expect(body).not.toContain(ASSIGNMENT_TITLE);

    attribution.expectAllRust('the other-tenant user is denied');

    pass(
      'a user from another tenant cannot see the course or its submissions',
      'course, assignments index and the submission API all answer 403; no course name, assignment title, score, attachment or comment leaks',
    );
  });

  test('7. backend attribution: the port answered and the fallback never did', async ({ page }) => {
    await login(page, STUDENT_EMAIL);

    // The attribution header is present at all: the edge is in a pilot posture.
    const health = await page.request.get('/health');
    expect(health.status()).toBe(200);
    expect(health.headers()[BACKEND_HEADER]).toBe('rust');

    // The control. A path that is deliberately NOT on the allowlist is decided
    // for Canvas, forwarded to the fallback and stamped `canvas`. Without this
    // probe, "everything says rust" would prove nothing — it could be a
    // constant header.
    const control = await page.request.get('/api/v1/users');
    expect(control.status()).toBe(200);
    expect(control.headers()[BACKEND_HEADER]).toBe('canvas');
    expect(control.headers()[UPSTREAM_MARKER]).toBe('the-upstream-answered-this');

    // And the fallback was consulted for that probe and for nothing the port
    // owns.
    //
    // The pilot posture forwards every request the allowlist does not name to
    // Rails — that is the posture working, not a leak — so the rule is NOT
    // "the fallback stayed silent" but "the fallback was consulted for no
    // request the edge would have decided for the port". The allowlist is the
    // same string the edge reads, so the two cannot disagree: a request the
    // port owns that reaches the fallback is a misroute (the class the stub
    // already caught for /courses/{id}/gradebook.csv), and a request the
    // pilot left to Rails is exactly what the fallback is there to answer.
    const hits = stubHits();
    const journeyHits = hits.filter((hit) => isJourneyPath(hit.path));
    expect(
      journeyHits,
      'the fallback must never answer a journey request',
    ).toEqual([]);
    expect(
      hits.filter((hit) => hit.path === '/api/v1/users'),
      'the control probe must reach the fallback exactly once',
    ).toHaveLength(1);
    const portOwned = hits.filter((hit) => edgeDecidesRust(hit.method, hit.path));
    expect(
      portOwned,
      'the fallback answered a request the port owns: the allowlist and the ' +
        'edge disagree about what the port answers',
    ).toEqual([]);

    pass(
      'backend attribution',
      'every journey answer carried x-star-edge-backend: rust; the control path was decided for canvas and reached the fallback once, and the fallback answered no request the port owns',
    );
  });

  // -------------------------------------------------------------------------
  // The gaps. This test is expected to FAIL on the first CI run: it records
  // what the port does not do yet, so the gap is loud instead of hidden
  // behind a skip. It is LAST on purpose — a failure in a serial group skips
  // the rest of the group, and nothing above may be hidden behind it.
  // -------------------------------------------------------------------------
  test('8. BLOCKED: the browser cannot upload a file, and the attachment never reaches a page', async ({
    page,
    browser,
  }, testInfo) => {
    const assignmentId = currentAssignmentId();
    await login(page, STUDENT_EMAIL);
    await page.goto(`/courses/${COURSE_ID}/assignments/${assignmentId}`);

    // Gap 1: the assignment page offers no upload control at all.
    const fileInputs = await page.locator('input[type="file"]').count();
    const multipartForms = await page
      .locator('form[enctype="multipart/form-data"]')
      .count();

    // Gap 2: the uploaded attachment is not on the student's page.
    const studentPage = await page.content();
    const studentSeesAttachment = studentPage.includes(UPLOAD_FILENAME);

    // Gap 3: nor on the teacher's page, nor in the SpeedGrader. The teacher
    // needs their own session, so they get their own context.
    const teacherContext = await browser.newContext({ baseURL: PILOT_BASE_URL });
    const teacherPage = await teacherContext.newPage();
    try {
      await login(teacherPage, TEACHER_EMAIL);
      await teacherPage.goto(`/courses/${COURSE_ID}/assignments/${assignmentId}`);
      const teacherSeesAttachment = (await teacherPage.content()).includes(
        UPLOAD_FILENAME,
      );
      await teacherPage.goto(
        `/courses/${COURSE_ID}/gradebook/speed_grader?assignment_id=${assignmentId}`,
      );
      const speedgraderSeesAttachment = (
        await teacherPage.content()
      ).includes(UPLOAD_FILENAME);

      // Gap 4: the bytes were never received. `submission_files` carries no
      // storage key and no byte column, so there is nothing to download back.
      const byteColumns = sql(
        `SELECT count(*) FROM information_schema.columns ` +
          `WHERE table_name = 'submission_files' AND column_name IN ` +
          `('storage_key', 'md5', 'file_state', 'byte_size', 'data')`,
      );
      const hasByteStorage = Number(byteColumns) > 0;

      const gaps: string[] = [];
      if (fileInputs === 0 && multipartForms === 0) {
        gaps.push(
          'the assignment page has no file-upload control (no input[type="file"], ' +
            'no multipart form): Canvas offers one, so the upload can only be ' +
            'driven through the API, not the browser',
        );
      }
      if (!studentSeesAttachment) {
        gaps.push(
          `the student's assignment page does not show the uploaded attachment ` +
            `(${UPLOAD_FILENAME}); the port stores it and the API returns it, but ` +
            `the page never renders it`,
        );
      }
      if (!teacherSeesAttachment) {
        gaps.push(
          `the teacher's assignment page does not show the uploaded attachment ` +
            `(${UPLOAD_FILENAME}) either`,
        );
      }
      if (!speedgraderSeesAttachment) {
        gaps.push(
          `the SpeedGrader does not show the uploaded attachment ` +
            `(${UPLOAD_FILENAME})`,
        );
      }
      if (!hasByteStorage) {
        gaps.push(
          'the attachment is metadata only: submission_files has no storage key ' +
            'and no byte column, so the uploaded bytes were never received and ' +
            'cannot be downloaded back',
        );
      }

      const detail =
        'the port accepts the upload through the API and stores the attachment ' +
        'metadata, but the browser cannot upload and no page shows the ' +
        'attachment';
      blocked('student uploads a file in the browser and sees it', detail);
      writeVerdicts();
      testInfo.annotations.push({
        type: 'BLOCKED',
        description: `${detail}: ${gaps.join('; ')}`,
      });

      // Failing, not skipping: CI must not present this as a pass.
      expect(
        gaps,
        'BLOCKED — the port is not at parity for the file upload in the browser. ' +
          'Unblocked by: a file-upload control on the assignment page, the ' +
          'attachment rendered on the student and teacher pages and in the ' +
          'SpeedGrader, and a byte store behind submission_files.',
      ).toEqual([]);
    } finally {
      await teacherContext.close();
    }
  });
});
