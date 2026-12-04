#!/usr/bin/env ruby
# frozen_string_literal: true

# Dump the PINNED Canvas' RUNTIME surface as JSON.
#
# Why this file exists
# --------------------
# INV-01 asks for the routes the pin SERVES, not the routes its source tree
# mentions. `config/routes.rb` is only the input to Rails' router: the mounted
# table is what `Rails.application.routes.routes` holds, and it differs from a
# reading of the source (ApiRouteSet draws, aliases, the /api/graphql POST
# route, the web pages). So the oracle for the Canvas side of the scope
# inventory has to be the running app.
#
# Why it is not `canvas-boot/canvas_introspection.rb`
# ---------------------------------------------------
# That script also enumerates every ActiveRecord descendant, every column of
# every table, every serializer and every permission. On the pinned Canvas
# that is ~351 models x columns and it exhausts the container's memory
# budget (it was OOM-killed at a 1600 MiB cap on 2026-12-05). The scope
# inventory needs the ROUTE table and the GraphQL root surface; neither needs
# the model graph. So this dump asks Rails for exactly that, and nothing else.
#
# It is READ-ONLY: it reads the router and the already-built GraphQL schema
# and prints JSON. It writes no row, touches no file and mutates no state.
#
# Usage (inside the Canvas container, as the `docker` user):
#
#   bundle exec rails runner migration/tools/inventory/canvas_runtime_dump.rb \
#     > canvas-runtime-capture.json
#
# See migration/tools/inventory/capture_canvas_runtime.sh for the exact
# `docker run` that produces the committed capture, and
# migration/tools/inventory/README.md for how the capture is consumed.

require "json"

out = {}

# ---------------------------------------------------------------------------
# Routes: the MOUNTED table.
# ---------------------------------------------------------------------------
# `route.path.spec.to_s` is the router's own spelling of the path, with Rails'
# parameter syntax (`:course_id`) and optional segments. The trailing
# `(.:format)` is a Rails artefact, not part of the URL Canvas serves, so it
# is stripped. `route.verb` is the HTTP verb the router answers; a route may
# answer more than one, so the verb string is kept whole.
routes = Rails.application.routes.routes.filter_map do |route|
  path = route.path.spec.to_s.sub(/\(\.:format\)\z/, "")
  verb = route.verb.to_s
  next if verb.nil? || verb.empty?

  {
    "verb" => verb,
    "path" => path,
    "controller" => route.defaults[:controller],
    "action" => route.defaults[:action],
    "name" => route.name,
    # The introspection script's `api` flag means "under /api/v1". The scope
    # inventory needs three families, so the raw path is kept and the family
    # is derived by the consumer.
    "api" => path.start_with?("/api/v1"),
  }
end
out["routes"] = routes

# ---------------------------------------------------------------------------
# GraphQL: the schema Canvas actually built, at runtime.
# ---------------------------------------------------------------------------
out["graphql"] = {
  "schema" => "CanvasSchema",
  "types" => (begin
    CanvasSchema.types.keys.sort
  rescue StandardError
    []
  end),
  "mutations" => (begin
    CanvasSchema.mutation.fields.keys.sort
  rescue StandardError
    []
  end),
  "queries" => (begin
    CanvasSchema.query.fields.keys.sort
  rescue StandardError
    []
  end),
}

out["meta"] = {
  "rails_version" => Rails.version,
  "ruby_version" => RUBY_VERSION,
  "routes_total" => out["routes"].length,
  "routes_api_v1" => out["routes"].count { |r| r["api"] },
  "graphql_queries" => out["graphql"]["queries"].length,
  "graphql_mutations" => out["graphql"]["mutations"].length,
  "graphql_types" => out["graphql"]["types"].length,
  "generated_at" => Time.now.utc.iso8601,
  "source": "Rails.application.routes.routes (mounted table) + CanvasSchema",
}

puts JSON.pretty_generate(out)
