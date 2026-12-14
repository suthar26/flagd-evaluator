# frozen_string_literal: true

# The unified cross-language benchmark (benchmarks/shared/SPEC.md) for Ruby.
# Run it with benchmarks/run-ruby.sh; usage: ruby unified.rb OUT.json
# (`--m1` is internal: the memory scenario, in a fresh process).

require "json"
require_relative "../lib/flagd_evaluator"

SMOKE = ENV["BENCH_SMOKE"] == "1"
ROUNDS = SMOKE ? 2 : 20
ROUND_SECONDS = SMOKE ? 0.02 : 0.25
ROOT = File.expand_path("../..", __dir__)
FLAGS = File.read("#{ROOT}/benchmarks/shared/flags.json")

API = { "environment" => "production", "service" => "checkout" }.freeze
SMALL = API.merge("targetingKey" => "user-123", "tier" => "premium", "role" => "admin",
                  "region" => "us-east", "score" => 85).freeze
LARGE = SMALL.merge((0...100).to_h do |i|
  ["attr_#{i}", ["value-#{i}", i * 7, i.even?, i * 1.5][i % 4]]
end).freeze

# id => flag, context, typed method, default, expected values, threads
SCENARIOS = {
  "U1" => ["simple-bool", API, :evaluate_boolean, false, [true], 1],
  "U2" => ["targeted-access", SMALL, :evaluate_boolean, false, [true], 1],
  "U3" => ["targeted-access", LARGE, :evaluate_boolean, false, [true], 1],
  "U4" => ["ab-test", SMALL, :evaluate_string, "", %w[control treatment], 1],
  "U5" => ["semver-gate", SMALL.merge("appVersion" => "2.4.1"), :evaluate_boolean, false, [true], 1],
  "U6" => ["targeted-access", SMALL, :evaluate_boolean, false, [true], 4],
  "U7" => ["targeted-access", LARGE, :evaluate_boolean, false, [true], 16]
}.freeze

def now = Process.clock_gettime(Process::CLOCK_MONOTONIC)

def seconds
  start = now
  yield
  now - start
end

def mean(values) = values.sum / values.size

def loaded(config)
  evaluator = FlagdEvaluator::FlagEvaluator.new
  load_config(evaluator, config)
  evaluator
end

def load_config(evaluator, config)
  result = evaluator.update_state(config)
  raise result[:error] unless result[:success]
end

def generated_flags(count)
  base = JSON.parse(FLAGS)["flags"]
  flags = (0...count).to_h { |i| ["flag-#{i}", base[i.even? ? "simple-bool" : "targeted-access"]] }
  JSON.generate({ "flags" => flags })
end

def rss_bytes
  4.times { GC.start }
  Integer(`ps -o rss= -p #{Process.pid}`) * 1024
end

# A loop per typed method, without `public_send` in the timed code.
def run(evaluator, method, flag, context, default, count)
  i = 0
  case method
  when :evaluate_boolean then (evaluator.evaluate_boolean(flag, context, default); i += 1) while i < count
  when :evaluate_string then (evaluator.evaluate_string(flag, context, default); i += 1) while i < count
  end
end

def evaluation_row(id, flag, context, method, default, expected, threads)
  evaluator = loaded(FLAGS)
  value = evaluator.public_send(method, flag, context, default)[:value]
  raise "#{id}: got #{value.inspect}" unless expected.include?(value)

  one = ->(count) { run(evaluator, method, flag, context, default, count) }
  round = lambda do |count|
    next seconds { one.(count) } if threads == 1

    seconds { Array.new(threads) { Thread.new { one.(count / threads) } }.each(&:join) }
  end
  count = [(ROUND_SECONDS / (round.(2000) / 2000)).to_i, threads].max / threads * threads
  2.times { round.(count) } # warmup
  ns = mean(Array.new(ROUNDS) { round.(count) / count }) * 1e9

  before = GC.stat(:total_allocated_objects)
  one.(1000)
  objects = (GC.stat(:total_allocated_objects) - before) / 1000.0
  notes = "#{method}; #{objects.round(1)} Ruby objects per call"
  notes += "; #{threads} threads on one evaluator, which holds the GVL; ns/op = wall time / total calls" if threads > 1
  { scenario: id, threads: threads, ns_per_op: ns, ops_per_sec: 1e9 / ns, notes: notes }
end

def load_row
  config = generated_flags(1000)
  evaluator = loaded(config)
  3.times { load_config(evaluator, config) }
  times = Array.new(ROUNDS) { seconds { load_config(evaluator, config) } }
  { scenario: "L1", threads: 1, ms: mean(times) * 1000, notes: "reload of 1,000 flags; strict validation" }
end

if ARGV == ["--m1"]
  config = generated_flags(10_000)
  evaluator = FlagdEvaluator::FlagEvaluator.new
  before = rss_bytes
  load_config(evaluator, config)
  print rss_bytes - before
  evaluator.evaluate("flag-0", {}) # keeps it alive
  exit
end

rows = SCENARIOS.map { |id, scenario| evaluation_row(id, *scenario) }
rows << load_row
rss = Array.new(SMOKE ? 1 : 5) { Integer(`#{RbConfig.ruby} #{__FILE__} --m1`) }
rows << { scenario: "M1", mb: mean(rss) / 1e6, notes: "RSS delta of 10,000 flags, mean of #{rss.size} fresh processes" }

EMPTY_ROW = { lang: "ruby", impl: "evaluator", impl_version: ENV.fetch("FLAGD_EVALUATOR_GIT_SHA", "unknown"),
              runtime: RUBY_ENGINE, runtime_version: RUBY_VERSION, scenario: nil, threads: nil, ns_per_op: nil,
              ops_per_sec: nil, bytes_per_op: nil, ms: nil, mb: nil, notes: nil }.freeze
rows.map! { |row| EMPTY_ROW.merge(row) }
File.write(ARGV.fetch(0), "#{JSON.pretty_generate(rows)}\n")
rows.each do |row|
  value = row[:ns_per_op] ? "#{row[:ns_per_op].round} ns" : row[:ms] ? "#{row[:ms].round(2)} ms" : "#{row[:mb].round(1)} MB"
  puts "#{row[:scenario]}  #{value.rjust(9)}  #{row[:notes]}"
end
