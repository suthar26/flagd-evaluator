# frozen_string_literal: true

require "json"
require "minitest/autorun"
require_relative "../lib/flagd_evaluator"

class FlagEvaluatorTest < Minitest::Test
  ROOT = File.expand_path("../..", __dir__)
  RULE = { "if" => [{ "==" => [{ "var" => "tier" }, "gold"] }, "on", "off"] }.freeze
  # The variable's name comes from the context, so the whole context is converted.
  DYNAMIC = { "if" => [{ "==" => [{ "var" => { "var" => "which" } }, "gold"] }, "on", "off"] }.freeze

  def setup
    @evaluator = FlagdEvaluator::FlagEvaluator.new
    flag = { "state" => "ENABLED", "variants" => { "on" => true, "off" => false }, "defaultVariant" => "off" }
    config = { "flags" => { "static" => flag.merge("metadata" => { "team" => "x" }),
                            "rule" => flag.merge("targeting" => RULE),
                            "dynamic" => flag.merge("targeting" => DYNAMIC) } }
    assert_equal({ success: true, error: nil }, @evaluator.update_state(config.to_json).slice(:success, :error))
  end

  def test_static_flag
    assert_equal({ value: false, variant: "off", reason: "STATIC", error_code: nil, error_message: nil,
                   flag_metadata: { "team" => "x" } }, @evaluator.evaluate("static", {}, true))
  end

  def test_string_and_symbol_context_keys
    [{ "tier" => "gold" }, { tier: "gold" }].each do |context|
      assert_equal "on", @evaluator.evaluate("rule", context, false)[:variant]
    end
    [{ "which" => "tier", "tier" => "gold" }, { which: "tier", tier: "gold" }].each do |context|
      assert_equal "on", @evaluator.evaluate("dynamic", context, false)[:variant]
    end
  end

  def test_unknown_flag_returns_the_default
    details = @evaluator.evaluate("missing", {}, :default)
    assert_equal [:default, "FLAG_NOT_FOUND"], details.values_at(:value, :error_code)
  end

  def test_invalid_context_is_a_result
    cycle = []
    cycle << cycle
    [Float::NAN, Object.new, 2**64, cycle, { 1 => 2 }].each do |bad|
      %w[rule dynamic].each do |flag|
        details = @evaluator.evaluate(flag, { "tier" => bad, "which" => "tier" }, :default)
        assert_equal [:default, "INVALID_CONTEXT"], details.values_at(:value, :error_code)
      end
    end
  end

  def test_rejected_update_keeps_serving
    result = @evaluator.update_state('{"flags": 1}')
    refute result[:success]
    refute_nil result[:error]
    assert_empty result[:changed_flags]
    assert_equal "on", @evaluator.evaluate("rule", { "tier" => "gold" }, false)[:variant]
  end

  def test_wrong_argument_types_raise
    assert_raises(TypeError) { @evaluator.evaluate("rule", "not a hash", false) }
    assert_raises(TypeError) { @evaluator.update_state(nil) }
    assert_raises(ArgumentError) { FlagdEvaluator::FlagEvaluator.new(unknown: true) }
  end

  # The core's results (see "Golden results" in ARCHITECTURE.md).
  def test_golden_results
    header, *lines = File.readlines(File.join(ROOT, "tests/fixtures/evaluation-golden.jsonl")).map { |l| JSON.parse(l) }
    checked = 0
    lines.group_by { |l| l["path"] }.each do |path, results|
      file = File.join(ROOT, path)
      next unless File.exist?(file) # a testbed that is not checked out

      # Some of the configurations break the schema on purpose.
      evaluator = FlagdEvaluator::FlagEvaluator.new(permissive: true)
      update = evaluator.update_state(File.read(file))
      assert update[:success], "#{path}: #{update[:error]}"
      results.group_by { |l| l["flag"] }.each do |flag, wants|
        header["contexts"].zip(wants).each do |context, line|
          want = line["result"]
          assert_golden want, evaluator.evaluate(flag, context || {}, :default), "#{path} #{flag} #{context}"
          checked += 1
        end
      end
    end
    assert_operator checked, :>=, 50
  end

  private

  def assert_golden(want, got, message)
    reason = want["reason"] == "FALLBACK" && !want.key?("variant") ? "DEFAULT" : want["reason"]
    use_default = want["errorCode"] || want["value"].nil?
    expected = { value: use_default ? :default : want["value"], variant: use_default ? nil : want["variant"],
                 reason: reason, error_code: want["errorCode"], error_message: want["errorMessage"],
                 flag_metadata: want["flagMetadata"] || {} }
    assert_equal expected, got, message
  end
end
