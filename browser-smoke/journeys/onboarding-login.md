# The onboarding/login journey — the page → actors → API/GraphQL/jobs/files map

Ledger rows **UI-01** and **UI-02**. The journey itself is
`browser-smoke/tests/onboarding-login-journey.spec.ts`; the fixture is
`browser-smoke/fixtures/seed-onboarding.sql`.

Canvas is pinned at `1c9f0bb8013ed69c4f2efe11fd483025469b7e6c`; every Canvas
line below is from that tree (`/Users/manojkumar/lms-migration/canvas-src`).
The port is `star-labs` on `origin/sprint/m-p5-candidate`.

## Why this family

UI-02 names the families in order and the first is onboarding/login. It is also
the family the repo covers least: the pre-existing `login-dashboard.spec.ts` is
two DOM-level tests (a redirect and a card), with no role, no stored outcome,
no error state and no locale. The tooling supports the family end to end —
the login page, the credential post, the session cookie, the dashboard's own
probes and the logout are all port-owned paths on the pilot allowlist, and the
database is readable from the job — so the seven points can be asserted
against the port's own state rather than against a rendered screen.

UI-01's warning is the point: *"Directory/file parity is not the goal."* A
journey that renders the right screen proves nothing, so every step below
asserts an **answer** (status, body, header, row) and names the Canvas line
that says what the answer should be.

## The map

### 1. `GET /login` — the login page

| | |
|---|---|
| **Canvas** | `get "login" => "login#new"` (config/routes.rb:928) → `LoginController#new` (app/controllers/login_controller.rb:30-39) → `redirect_to_specific_provider` (app/controllers/login_controller.rb:168-173) → `get "login/canvas" => "login/canvas#new"` (config/routes.rb:932) → `app/views/login/canvas/new.html.erb:30` renders `login/canvas/_new_login_content`, whose form is at `app/views/login/canvas/_new_login_content.html.erb:54` |
| **Port** | `GET /login` → `star-ui/src/handlers/login.rs:93` (`login_form`) → `star-ui/templates/login.html:30` |
| **Actors** | anonymous. (Canvas redirects to the account's authentication provider first; the port serves the page directly — a route-shape difference, not a behaviour one: the same form, the same ids, the same field names.) |
| **API / GraphQL / jobs** | none. No GraphQL operation, no job, no database read. |
| **Files** | Canvas loads the `login` CSS and JS bundles (`css_bundle :login`, `js_bundle :login`, app/views/login/canvas/new.html.erb:20-21) and the inline logo partial (`app/views/login/canvas/_instructure_logo.svg`). The port serves its own embedded sheet, `/static/{hash}/app.css` (`star-ui/src/assets.rs:36-38`), and the shell's bundle under `/_app/{dir}/{group}/{file}`. Both are on the pilot allowlist, so both are answered by the port. |

### 2. `POST /login/canvas` — the credential post

The form's own contract, field by field — the DOM a browser journey drives:

| | Canvas | Port |
|---|---|---|
| form | `form_for :pseudonym_session, url: …/login/canvas, html: {id: "login_form"}` (app/views/login/canvas/_new_login_content.html.erb:54) | `<form id="login_form" method="post" action="/login/canvas">` (star-ui/templates/login.html:30) |
| handle field | `pseudonym_session[unique_id]`, id `pseudonym_session_unique_id`, autofocus (…_new_login_content.html.erb:62-63) | `email`, id `pseudonym_session_unique_id`, autofocus (star-ui/templates/login.html:35) — **same id, different name** |
| password field | `pseudonym_session[password]`, id `pseudonym_session_password`, `role="textbox"` (…:66-67) | `password`, id `pseudonym_session_password` (star-ui/templates/login.html:39) — **same id, different name** |
| submit | `submit_tag t('log_in', 'Log In')` → `<input type="submit" name="commit" value="Log In">` (…:81) | `<button type="submit" class="Button Button--login">Log In</button>` (star-ui/templates/login.html:42) — the same accessible name, no `commit` field |
| heading | `<h1 class="ui-helper-hidden-accessible">Log In</h1>` (…:55-57) | `<h1 class="screenreader-only">Log In</h1>` (star-ui/templates/login.html:12) |
| remember me | `f.check_box :remember_me` — "Stay signed in" (…:73) | none |

The field **names** differ (the port posts `email`/`password`, Canvas posts
`pseudonym_session[unique_id]`/`pseudonym_session[password]`), so anything that
replays Canvas' own request body against the port has to be renamed. The ids,
the labels, the heading and the submit's accessible name are Canvas'.

| | |
|---|---|
| **Canvas** | `post "login/canvas" => "login/canvas#create"` (config/routes.rb:935) → `Login::CanvasController#create` (app/controllers/login/canvas_controller.rb:53-175) |
| **Port** | `POST /login/canvas` → `star-ui/src/handlers/login.rs:128` (`login_submit`) |
| **Actors** | anonymous → authenticated. The actor is the account the email names: the lookup is by `unique_id` (Canvas) / `email` (the port), and the role that comes back is the **row's** role, never the client's (`star-ui/src/session.rs:106-111`). |
| **Database read** | Canvas: `Pseudonym.authenticate` (app/controllers/login/canvas_controller.rb:116) → the pseudonym and its user. The port: `SELECT id, password_hash, role FROM users WHERE email = $1` (`star-ui/src/handlers/login.rs:166`). **The port's query has no `workflow_state` filter — see the gap list.** |
| **Database write** | Canvas writes **two** things on a successful login: a new authenticity token (`reset_authenticity_token!`, app/controllers/login/shared.rb:82) and an **audit row** — `Auditors::Authentication.record(pseudonym, "login")` (app/controllers/login/shared.rb:83) lands in `auditor_authentication_records` (`self.table_name`, app/models/auditors/active_record/authentication_record.rb:28). The port writes **neither**: the login stores only the in-process rate-limiter counters and a stateless JWT. |
| **Rate limit** | Canvas: `Canvas::Security::LoginRegistry` (lib/canvas/security/login_registry.rb:62-77) in Redis — `allow_login_attempt?` is `total < max_attempts` (:115) with `DEFAULT_LOGIN_ATTEMPTS = 10` (lib/canvas/security/password_policy.rb:28) and a 5-minute TTL on the counter (:149); the attempt that trips it answers `:too_many_attempts` (:138-141). The port: an in-process `Mutex<HashMap>` (`star-auth/src/lib.rs:61-137`), the same ten attempts, a 30-minute window (`star-auth/src/lib.rs:47`). |
| **Session** | Canvas: the Rails session (`reset_session_for_login`, app/controllers/login/canvas_controller.rb:66) plus the optional `remember_user` cookie ("Stay signed in", app/views/login/canvas/_new_login_content.html.erb:73). The port: a stateless HS256 JWT (`star-auth/src/lib.rs:350-368`) in an HttpOnly, SameSite=Lax `star_session` cookie (`star-ui/src/session.rs:229-235`) — **no remember-me**. |
| **Jobs** | none. Canvas publishes a live event (`Canvas::LiveEvents.logged_in`, app/controllers/login/shared.rb:93) — a pub/sub, not a job — and the port publishes nothing. |
| **Files** | none. |

### 3. `GET /dashboard` — where the credential post lands

| | |
|---|---|
| **Canvas** | `get "dashboard" => "users#user_dashboard"` (config/routes.rb:1083) → `app/controllers/users_controller.rb:406`; the page is the React/TS dashboard shell. |
| **Port** | `GET /dashboard` → `star-ui/src/handlers/dashboard.rs`; the page is the Svelte shell. |
| **Actors** | the signed-in user. The dashboard's content is role-shaped: the card's enrollment type and management flag come from the **enrollment row**, not from the session. |
| **API the page makes** | `GET /api/v1/dashboard/dashboard_cards` — Canvas: config/routes.rb:1839 → `users#dashboard_cards` (app/controllers/users_controller.rb:600); the port: `star-dashboard/src/lib.rs:726-733` with the same semantics at :740-815 (`TeacherEnrollment`/`StudentEnrollment`, `can_manage`). · `GET /api/v1/users/self/todo` — Canvas: config/routes.rb:1789 → `users#todo_items`; the port: `star-dashboard/src/lib.rs:1503`. · `GET /api/v1/conversations/unread_count` — Canvas: config/routes.rb:2040 → `conversations#unread_count`; the port: `star-conversations/src/lib.rs:1459`. · `GET /api/v1/auth/me` — **the port's own**, no Canvas route: `star-auth/src/lib.rs:408,649-655`; Canvas puts the current user in `window.ENV` instead. |
| **GraphQL** | none on this journey's pages, on either side. |
| **Jobs** | none. |
| **Files** | the shell's JS bundle (`/_app/{dir}/{group}/{file}`), the Canvas sheets (`/canvas/{rev}/{variant}/{file}`), the fonts and the images those sheets reference, the favicon — all embedded by the port (`star-ui/src/assets.rs`) and all on the pilot allowlist. |

### 4. `POST /logout` (the shell posts it with `_method=delete`)

| | |
|---|---|
| **Canvas** | `delete "logout" => "login#destroy"` (config/routes.rb:930) → `app/controllers/login_controller.rb:83-89` → `logout_current_user` (app/controllers/application_controller.rb:2961-2965) → `stamp_logout_time!` (app/models/user.rb:3856-3858) → `User.where(id: self).update_all(last_logged_out: Time.zone.now)`. The form is `form_tag logout_path, method: :delete` (app/views/login/logout_confirm.html.erb:39). |
| **Port** | `POST /logout` (+`_method=delete`, rewritten by `star-ui/src/method_override.rs`) → `star-ui/src/handlers/login.rs:236` → the same column, `star-ui/src/handlers/login.rs:252`. |
| **Actors** | the signed-in user. |
| **Stored outcome** | `users.last_logged_out` — **the same row Canvas writes**. |
| **Session** | the stamp, not the client, ends the session: a token minted before the stamp is refused (`star-ui/src/session.rs:120-123`; Canvas: lib/authentication_methods.rb:209-220 — "Invalidating session: Session created before user logged out."). |
| **API / GraphQL / jobs / files** | none. |

## The seven points, and what proves each

| Point | Verdict | The assertion that proves it |
|---|---|---|
| **1. Network attribution** | **PROVED** | Every answer the browser received whose path the **pilot's own allowlist** (`STAR_EDGE_RUST_ROUTES`) decides for the port carried `x-star-edge-backend: rust`; the fallback's hit log holds no request the port owns; and a path deliberately off the allowlist reached the fallback exactly once and came back stamped `canvas` with the upstream marker. Spec step 8. |
| **2. Stored outcome** | **DEVIATION** | The logout half is **proved**: `users.last_logged_out` is written, and the token put back into the cookie jar is still refused, so the outcome was stored and not held in the client. The login half is **not** what Canvas writes: Canvas writes an `auditor_authentication_records` row for every successful login (app/controllers/login/shared.rb:83) and the port writes none — the journey reads the row count back out of the port's own database and gets `0`. Spec steps 2 and 6. |
| **3. Denied role** | **DEVIATION** | The journey is role-paired: the identical login, run as the teacher and as the student, produces the two roles' own cards out of the port's API (`TeacherEnrollment`/`canManage: true` vs `StudentEnrollment`/`canManage: false`) and each session names its own row. The **refusal** Canvas makes is the one the port does not make: Canvas refuses a deleted account at login (app/controllers/login/canvas_controller.rb:150-153) and the port admits it. Spec steps 3 and 4. |
| **4. Reload** | **PROVED** | After the credential post, a reload of `/dashboard` is still the dashboard, and the role it shows comes from the `users` row, not from the token (`star-ui/src/session.rs:106-111`). Spec steps 2 and 3. |
| **5. Accessibility / keyboard** | **PROVED** | Canvas' own field ids and names (`pseudonym_session_unique_id`, `pseudonym_session_password`), the labels resolving by accessible name, the visually hidden `Log In` heading, the handle field taking focus on load, `Tab` walking email → password → Log In, and `Enter` submitting the form to a completed login. Spec step 1. |
| **6. Localization** | **NOT PROVABLE** | The port has no locale machinery: `?session_locale=fr` and `Accept-Language: fr` leave the page byte-identical, `window.ENV` carries none of Canvas' locale keys (application_controller.rb:416-431), and no date, number or string is localized. The journey measures the gap rather than skipping it. Spec step 7. |
| **7. Error states** | **DEVIATION** | The failure *paths* are the port's own and none of them leaks an account (a wrong password and an unknown email answer identically, as Canvas does); the **status and the body** differ from Canvas on every failure (401 / 422+403 / 403 against Canvas' 400, and four different sentences). Spec step 5. |

## The gaps, with the exact change each one needs

1. **A deleted account can sign in.** Canvas refuses it
   (app/controllers/login/canvas_controller.rb:150-153 → app/models/pseudonym.rb:379
   → app/models/user.rb:1238-1240) with
   *"That user account has been deleted.  Please contact your system administrator
   to have your account re-activated."* The port's lookup is
   `star-ui/src/handlers/login.rs:166` — add `AND workflow_state <> 'deleted'`
   (Canvas' `unavailable?` is exactly `deleted?`) and answer the refusal the way
   `unsuccessful_login` does. The same hole is on the API login,
   `star-auth/src/lib.rs:612-613`.
2. **The login writes no audit row.** Canvas writes one per successful login
   (app/controllers/login/shared.rb:83 → `auditor_authentication_records`,
   app/models/auditors/active_record/authentication_record.rb:28). The port has
   the table (`migration/crates/star-db/migrations/0223_canvas_schema_tables_a.sql:402`)
   and no writer: the `star-auth` login handler needs the insert, with the
   `event_type` of `login` and the `account_id`/`user_id`/`pseudonym_id` of the
   account.
3. **The failure status and body are not Canvas'.** Canvas answers **400** and
   re-renders the login page for every failure
   (app/controllers/login/canvas_controller.rb:184-211). The port answers 401
   (`star-ui/src/handlers/login.rs:201`), **422** when the `_csrf` field is
   missing (the form decoder refuses the body before the handler runs —
   `LoginForm._csrf` is a required field, `star-ui/src/handlers/login.rs:83`)
   and 403 when the token mismatches (:136), and 403 for the lockout (:162) —
   all with its own wording. Canvas' wording is *"Please verify your username
   or password and try again."*, *"Invalid Authenticity Token"* and *"Too many
   failed login attempts. Please try again later or contact your system
   administrator."*
4. **Canvas warns as the lock approaches** ("After %{attempts} more attempt(s),
   your account will be locked.", app/controllers/login/canvas_controller.rb:125-133)
   and the port never does; the port also holds the lock for 30 minutes
   (`star-auth/src/lib.rs:47`) where Canvas' counter expires after 5
   (lib/canvas/security/login_registry.rb:144).
5. **There is no locale.** Canvas resolves the locale per request
   (application_controller.rb:62, :1155-1159 → lib/locale_selection.rb:21-61) and
   localizes the page, the dates and the numbers with it. The port has no
   `locale` in `star-ui` or `star-api`, reads no `Accept-Language`, and sets
   none of the ENV keys Canvas sets (application_controller.rb:416-431).
6. **There is no "Stay signed in".** Canvas offers the `remember_me` checkbox
   (app/views/login/canvas/_new_login_content.html.erb:73) and keeps a
   `remember_user` cookie; the port's session is a stateless JWT with a fixed
   seven-day lifetime and no remember-me.
