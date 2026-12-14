# frozen_string_literal: true

require "timeout"
require_relative "test_helper"

class FlagEvaluatorTest < Minitest::Test
  include EvaluatorHelpers

  TIER = { if: [{ "==": [{ var: "tier" }, "gold"] }, "on", "off"] }.freeze
  TYPES = %i[boolean string number integer float object].freeze
  CONFIG = {
    metadata: { flagSet: "set-a", "$internal": "x" },
    flags: {
      static: { state: "ENABLED", variants: { on: true }, defaultVariant: "on", metadata: { team: "x" } },
      disabled: { state: "DISABLED", variants: { on: true }, defaultVariant: "on" },
      # Reads `x`: only the keys the rule reads are converted.
      read: { state: "ENABLED", variants: { a: "A" }, defaultVariant: "a",
              targeting: { if: [{ var: "x" }, "a", "a"] } },
      # The variable's name is computed: the whole context is converted.
      whole: { state: "ENABLED", variants: { a: "A" }, defaultVariant: "a",
               targeting: { if: [{ var: { cat: ["x", ""] } }, "a", "a"] } },
      tier: { state: "ENABLED", variants: { on: true, off: false }, defaultVariant: "off", targeting: TIER }
    }
  }.freeze

  def setup
    @evaluator = new_evaluator(CONFIG)
  end

  def nested(levels) = levels.times.reduce("leaf") { |value, _| [value] }

  # --- Results ---

  def test_result_shape
    assert_equal({ value: true, variant: "on", reason: "STATIC", error_code: nil, error_message: nil,
                   flag_metadata: { "flagSet" => "set-a", "team" => "x" } }, @evaluator.evaluate("static", {}))
  end

  def test_disabled_flag_is_not_an_error
    want = { variant: nil, reason: "DISABLED", error_code: nil, error_message: nil,
             flag_metadata: { "flagSet" => "set-a" } }
    assert_equal want.merge(value: nil), @evaluator.evaluate("disabled", {})
    TYPES.each do |type|
      assert_equal want.merge(value: :default), @evaluator.public_send("evaluate_#{type}", "disabled", {}, :default)
    end
  end

  def test_unknown_flag_is_flag_not_found_whatever_the_context
    ["missing", ""].product([{}, { "x" => Float::NAN }]).each do |key, context|
      result = @evaluator.evaluate(key, context)
      assert_equal [nil, "ERROR", "FLAG_NOT_FOUND", { "flagSet" => "set-a" }],
                   result.values_at(:value, :reason, :error_code, :flag_metadata)
      refute_nil result[:error_message]
    end
  end

  def test_no_configuration_means_no_flags
    evaluator = FlagdEvaluator::FlagEvaluator.new
    2.times do
      assert_equal "FLAG_NOT_FOUND", evaluator.evaluate("static", {})[:error_code]
      assert_equal({}, evaluator.evaluate_all({}))
      assert_equal({}, evaluator.flag_set_metadata)
      refute evaluator.update_state("{not json")[:success] # also after a rejected first update
    end
  end

  def test_results_are_the_callers_own
    evaluator = new_evaluator({ flags: { f: flag(variants: { off: { k: [1] } }, metadata: { m: "v" }) } })
    [-> { evaluator.evaluate("f", {}) }, -> { evaluator.evaluate_all({})["f"] }].each do |evaluate|
      result = evaluate.call
      result[:value]["k"] << 2
      result[:flag_metadata]["m"] << "mutated"
      assert_equal [{ "k" => [1] }, { "m" => "v" }], evaluate.call.values_at(:value, :flag_metadata)
    end
  end

  def test_standard_reasons_are_constants
    assert_equal FlagdEvaluator::Reason::TARGETING_MATCH, @evaluator.evaluate("tier", { "tier" => "gold" })[:reason]
  end

  # --- Typed methods (the rule itself is covered by the typed golden fixture) ---

  def test_number_accepts_any_number_unchanged
    values = { int: 2, float: 2.5, integral: 2.0, u64: 2**64 - 1 }
    flags = values.transform_values { |v| flag(variants: { off: v }) }
    evaluator = new_evaluator({ flags: flags.merge(bool: flag, string: flag(variants: { off: "2" })) })
    values.each { |key, want| assert_same want, evaluator.evaluate_number(key.to_s, {}, 0)[:value] }
    %w[bool string].each do |key|
      assert_equal [0, nil, "ERROR", "TYPE_MISMATCH"],
                   evaluator.evaluate_number(key, {}, 0).values_at(:value, :variant, :reason, :error_code)
    end
  end

  def test_default_is_returned_as_given
    default = Object.new
    TYPES.each do |type|
      assert_same default, @evaluator.public_send("evaluate_#{type}", "missing", {}, default)[:value]
    end
  end

  # --- Context rule ---

  def test_string_and_symbol_context_keys
    [{ "tier" => "gold" }, { tier: "gold" }, { "tier" => "gold", tier: "x" }, { tier: "x", "tier" => "gold" }].each do |context|
      assert_equal "on", @evaluator.evaluate("tier", context)[:variant], context
      assert_equal "on", @evaluator.evaluate_all(context)["tier"][:variant], context
    end
  end

  def test_value_breaking_the_rule_is_invalid_context
    hash_cycle = {}
    hash_cycle["self"] = hash_cycle
    array_cycle = []
    array_cycle << array_cycle
    [hash_cycle, array_cycle, Float::NAN, Float::INFINITY, -Float::INFINITY, { "y" => [1.0, Float::NAN] }, nested(128),
     Object.new, :symbol, Time.now, 1r, 2**64, -(2**63) - 1, "\xff", "\xff".b, { 1 => "a" }].each do |bad|
      %w[read whole].each do |key|
        result = @evaluator.evaluate(key, { "x" => bad })
        assert_equal %w[ERROR INVALID_CONTEXT], result.values_at(:reason, :error_code)
        assert result[:error_message].start_with?("Context cannot be converted to JSON: "), result
        assert_equal [:d, "INVALID_CONTEXT"],
                     @evaluator.evaluate_string(key, { "x" => bad }, :d).values_at(:value, :error_code)
      end
    end
  end

  def test_value_within_the_rule_is_evaluated
    [nested(127), 2**64 - 1, -(2**63), 1e308, nil, "é\u{1f600}", "é".encode("ISO-8859-1"), Class.new(Hash).new].each do |value|
      %w[read whole].each do |key|
        assert_equal ["A", "TARGETING_MATCH"], @evaluator.evaluate(key, { "x" => value }).values_at(:value, :reason)
      end
    end
  end

  def test_unread_values_are_not_converted
    context = { 1 => "bad key", "other" => Float::NAN, "x" => "ok" }
    assert_equal "TARGETING_MATCH", @evaluator.evaluate("read", context)[:reason]
    assert_equal "INVALID_CONTEXT", @evaluator.evaluate("whole", context)[:error_code]
  end

  def test_the_callers_flagd_is_ignored_but_not_keys_that_start_like_it
    ["$flagd", :$flagd].product(%w[read whole]).each do |key, flag_key|
      assert_equal "TARGETING_MATCH", @evaluator.evaluate(flag_key, { key => Object.new })[:reason]
    end
    rule = { if: [{ "==": [{ var: "$flagdUser" }, "u"] }, "on", "off"] }
    evaluator = new_evaluator({ flags: { f: flag(rule) } })
    assert_equal "on", evaluator.evaluate("f", { "$flagdUser" => "u" })[:variant]
  end

  def test_nil_is_a_value_and_not_a_missing_key
    evaluator = new_evaluator({ flags: { f: flag({ if: [{ "==": [{ var: ["x", "unset"] }, "unset"] }, "on", "off"] }),
                                         whole: flag({ if: [{ "==": [{ var: [{ cat: ["x"] }, "unset"] }, "unset"] }, "on", "off"] }) } })
    [{}, { "x" => nil }, { x: nil }].each do |context|
      assert_equal evaluator.evaluate("whole", context)[:variant], evaluator.evaluate("f", context)[:variant], context
    end
  end

  def test_oversized_context_is_measured_after_filtering
    big = "x" * (1024 * 1024 + 10)
    %w[read whole].each { |key| assert_equal "INVALID_CONTEXT", @evaluator.evaluate(key, { "x" => big })[:error_code] }
    assert_nil @evaluator.evaluate("read", { "junk" => big })[:error_code]
  end

  def test_context_is_not_changed
    context = { "x" => { "a" => [1] }, tier: "gold" }.each_value(&:freeze).freeze
    %w[read whole tier].each { |key| assert_nil @evaluator.evaluate(key, context)[:error_code] }
  end

  def test_deep_values_fit_the_small_stack_of_a_fiber
    deep_hash = 127.times.reduce("leaf") { |value, _| { "x" => value } }
    [nested(127), deep_hash].each do |value|
      result = Fiber.new { [@evaluator.evaluate("whole", { "x" => value }), @evaluator.evaluate_all({ "x" => value })] }.resume
      assert_equal ["A", "A"], [result[0][:value], result[1]["whole"][:value]]
    end
  end

  # --- evaluate_all ---

  def test_evaluate_all_equals_evaluate
    contexts = [{}, { "tier" => "gold" }, { x: [1, { a: 2 }] },
                # Values that fail the whole context, or one flag only.
                { "tier" => "gold", "junk" => Float::NAN }, { "tier" => "gold", "junk" => nested(500) },
                { "tier" => "gold", "junk" => "x" * (1024 * 1024 + 10) }, { "tier" => Float::NAN, "x" => 1 }]
    config = { flags: CONFIG[:flags].merge(boom: flag({ throw: "boom" })) }
    [new_evaluator(CONFIG), new_evaluator(config, permissive: true)].each do |evaluator|
      contexts.each do |context|
        all = evaluator.evaluate_all(context)
        assert_operator all.size, :>=, 5
        all.each { |key, result| assert_same evaluator.evaluate(key, context), result, key }
      end
    end
  end

  # --- Configuration ---

  def test_update_result
    evaluator = FlagdEvaluator::FlagEvaluator.new
    names = CONFIG[:flags].keys.map(&:to_s).sort
    assert_equal({ success: true, error: nil, changed_flags: names }, evaluator.update_state(CONFIG.to_json))
    assert_equal [], evaluator.update_state(CONFIG.to_json)[:changed_flags]
    changed = { flags: CONFIG[:flags].except(:read).merge(tier: flag, new: flag) }
    assert_equal %w[new read tier], (evaluator.update_state(changed.to_json)[:changed_flags] & %w[new read tier])
    assert_equal "STATIC", evaluator.evaluate("tier", {})[:reason]
  end

  def test_rejected_update_keeps_serving
    ['{"flags": {"bad": {"state": "NOPE"}}}', "{not json", "a: [", "", "{\"flags\": {}}\xff", "[" * 1000].each do |bad|
      result = @evaluator.update_state(bad)
      assert_equal [false, []], result.values_at(:success, :changed_flags), bad
      assert_kind_of String, result[:error]
      assert_equal "on", @evaluator.evaluate("tier", { "tier" => "gold" })[:variant]
      assert_equal({ "flagSet" => "set-a" }, @evaluator.flag_set_metadata)
    end
  end

  def test_yaml
    evaluator = new_evaluator("flags:\n  f:\n    state: ENABLED\n    variants: {a: 1}\n    defaultVariant: a\n")
    assert_equal 1, evaluator.evaluate("f", {})[:value]
  end

  def test_permissive_accepts_a_configuration_that_breaks_the_schema
    config = { flags: { f: flag(variants: { off: [1] }) } }.to_json
    refute FlagdEvaluator::FlagEvaluator.new.update_state(config)[:success]
    assert_equal [1], new_evaluator(config, permissive: true).evaluate("f", {})[:value]
  end

  def test_flag_set_metadata_is_a_copy
    @evaluator.flag_set_metadata["flagSet"] = "changed"
    assert_equal({ "flagSet" => "set-a" }, @evaluator.flag_set_metadata)
  end

  # --- Lifecycle and misuse ---

  def test_close
    2.times { assert_nil @evaluator.close }
    calls = [-> { @evaluator.evaluate("static", {}) }, -> { @evaluator.evaluate_all({}) },
             -> { @evaluator.update_state("{}") }, -> { @evaluator.flag_set_metadata }]
    calls += TYPES.map { |type| -> { @evaluator.public_send("evaluate_#{type}", "static", {}, nil) } }
    calls.each { |call| assert_match(/closed/, assert_raises(RuntimeError, &call).message) }
  end

  def test_misuse_raises
    [-> { @evaluator.evaluate(nil, {}) }, -> { @evaluator.evaluate("static", nil) },
     -> { @evaluator.evaluate_all("not a hash") }, -> { @evaluator.evaluate_boolean("static", nil, false) },
     -> { @evaluator.update_state(nil) }].each { |call| assert_raises(TypeError, &call) }
    assert_raises(ArgumentError) { FlagdEvaluator::FlagEvaluator.new(unknown: true) }
  end

  # --- Concurrency and memory ---

  # Both configurations give "on" for the context, by different keys.
  def test_updates_while_other_threads_evaluate
    other = { flags: { tier: flag({ if: [{ "==": [{ var: "x" }, "\u00e9"] }, "on", "off"] }) } }.to_json
    context = { "tier" => "gold", "x" => "\u00e9".encode("ISO-8859-1") }
    updater = Thread.new { 50.times { [other, CONFIG.to_json].each { |c| @evaluator.update_state(c) } } }
    readers = 8.times.map do
      Thread.new do
        2000.times.all? do
          [@evaluator.evaluate("tier", context), @evaluator.evaluate_all(context)["tier"]].all? { |r| r[:variant] == "on" }
        end
      end
    end
    Timeout.timeout(60) { assert readers.all?(&:value) && updater.join }
  end

  def test_gc_stress
    context = { "tier" => "gold", x: [1, "a", { "b" => 2.5 }] }
    want = [@evaluator.evaluate("tier", context), @evaluator.evaluate_all(context)]
    GC.stress = true
    got = 3.times.map { [@evaluator.evaluate("tier", context), @evaluator.evaluate_all(context)] }
    GC.stress = false
    got.each { |results| assert_equal want, results }
  ensure
    GC.stress = false
  end
end

class EvaluateTargetingTest < Minitest::Test
  def evaluate(...) = FlagdEvaluator.evaluate_targeting(...)

  def test_rules_and_operators
    rule = { if: [{ "==": [{ var: "tier" }, "gold"] }, "on", "off"] }
    assert_equal({ success: true, result: "on", error: nil }, evaluate(rule, { "tier" => "gold" }))
    assert_equal true, evaluate({ "sem_ver" => [{ "var" => "v" }, ">=", "1.2.0"] }, { v: "1.3.0" })[:result]
    assert_equal false, evaluate({ "starts_with" => [{ "var" => "e" }, "admin@"] }, { e: "user@x" })[:result]
  end

  def test_errors
    result = evaluate({ "unknown_operator" => [1] }, {})
    assert_equal [false, nil], result.values_at(:success, :result)
    assert_kind_of String, result[:error]
    assert_raises(ArgumentError) { evaluate({ "var" => Object.new }, {}) }
    assert_raises(ArgumentError) { evaluate({}, { "x" => Float::NAN }) }
  end
end
