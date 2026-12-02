# Compare one live JSON body against the recorded Canvas corpus case.
#
# The recorded corpus is the behavioural spec: `courses-get-courses.toml`
# carries the recorded status and `courses-get-courses.body` the recorded
# answer. This script compares a live body against that recording and reports
# WHERE the two differ, never WHAT they differ by.
#
# The report carries field paths and the kind of difference only. A body is
# the application's data, and the artifact this script writes is published:
# a value that leaks into it is a course name, a student or a timestamp in a
# CI artifact. The wildcard convention is the corpus' own: `[..]` in a
# recorded value matches any run of characters.
#
# Usage:
#   compare_recorded_body.rb --case /corpus/courses-get-courses.toml \
#       --body /tmp/oracle/actor_courses.json --out /tmp/oracle/body-verdict.json
#
# Exit codes: 0 the live body matches the recording, 2 it does not,
# 3 the recording or the live body could not be read at all.
require "json"

WILDCARD = "[..]"

options = {}
until ARGV.empty?
  flag = ARGV.shift
  value = ARGV.shift
  options[flag.to_s.sub(%r{\A--}, "")] = value
end

case_path = options["case"]
body_path = options["body"]
out_path = options["out"]

abort("compare_recorded_body.rb needs --case, --body and --out") if
  case_path.nil? || body_path.nil? || out_path.nil?

recorded_body_path = case_path.sub(/\.toml\z/, ".body")

begin
  recorded_toml = File.read(case_path)
  recorded_body = JSON.parse(File.read(recorded_body_path))
rescue Errno::ENOENT, JSON::ParserError => error
  warn("the recorded case could not be read: #{error.class}")
  exit 3
end

status_match = recorded_toml.match(/^\s*status\s*=\s*(\d+)/)
recorded_status = status_match ? status_match[1].to_i : nil

begin
  live_text = File.read(body_path)
  live_body = live_text.strip.empty? ? nil : JSON.parse(live_text)
rescue Errno::ENOENT => error
  warn("the live body could not be read: #{error.class}")
  exit 3
rescue JSON::ParserError
  live_body = nil
end

# The path and query of an absolute URL, or nil when it is not one.
#
# A server reports its OWN address in the absolute URLs it returns. Two
# servers on different hosts -- a container and a runner -- report
# different addresses for the same resource, and that is not a behavioural
# difference. The corpus wildcards the port in the one absolute URL it
# carries, for the same reason.
def url_path(value)
  return nil unless value.is_a?(String) && value.match?(%r{\Ahttps?://})

  without_scheme = value.sub(%r{\Ahttps?://}, "")
  slash = without_scheme.index("/")
  return "" if slash.nil?

  without_scheme[slash..]
end

# True when `actual` satisfies `recorded`, honouring the corpus' wildcard.
def wildcard_match?(recorded, actual)
  left = url_path(recorded)
  right = url_path(actual)
  # Two absolute URLs are compared by their path and query.
  return wildcard_match?(left, right) if left && right

  return recorded == actual unless recorded.is_a?(String) && recorded.include?(WILDCARD)

  parts = recorded.split(WILDCARD)
  position = 0
  parts.each_with_index do |part, index|
    next if part.empty?

    if index.zero?
      return false unless actual.start_with?(part)

      position = part.length
      next
    end
    found = actual.index(part, position)
    return false if found.nil?

    position = found + part.length
  end
  return false if parts.last && !parts.last.empty? && position != actual.length

  true
end

# The differences are paths and kinds. No value is ever reported.
def differences(recorded, actual, path = "$")
  diffs = []
  if recorded.is_a?(Hash) && actual.is_a?(Hash)
    missing = recorded.keys - actual.keys
    extra = actual.keys - recorded.keys
    diffs << "#{path}: missing fields #{missing.sort.join(',')}" unless missing.empty?
    diffs << "#{path}: extra fields #{extra.sort.join(',')}" unless extra.empty?
    recorded.each do |key, value|
      next unless actual.key?(key)

      diffs.concat(differences(value, actual[key], "#{path}.#{key}"))
    end
    return diffs
  end
  if recorded.is_a?(Array) && actual.is_a?(Array)
    if recorded.length != actual.length
      diffs << "#{path}: length #{recorded.length}, got #{actual.length}"
      return diffs
    end
    recorded.each_with_index do |value, index|
      diffs.concat(differences(value, actual[index], "#{path}[#{index}]"))
    end
    return diffs
  end
  if recorded.is_a?(String) && actual.is_a?(String) && recorded.include?(WILDCARD)
    diffs << "#{path}: different" unless wildcard_match?(recorded, actual)
    return diffs
  end
  # A boolean is not a number, and Ruby's `true == 1` is false anyway, but
  # `true == 1` is true in other languages: the comparison says so here
  # rather than relying on the reader to remember it.
  bool_mismatch = (recorded == true || recorded == false) != (actual == true || actual == false)
  diffs << "#{path}: different" if bool_mismatch || recorded != actual
  diffs
end

if live_body.nil?
  diffs = ["$: no JSON body"]
else
  diffs = differences(recorded_body, live_body)
end

verdict = {
  "recorded_status" => recorded_status,
  "matches" => diffs.empty?,
  "difference_count" => diffs.length,
  "differences" => diffs,
}
File.write(out_path, JSON.pretty_generate(verdict) + "\n")
puts JSON.generate("matches" => verdict["matches"], "difference_count" => diffs.length)
diffs.each { |diff| puts "  #{diff}" }

exit(diffs.empty? ? 0 : 2)
