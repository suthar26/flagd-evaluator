# frozen_string_literal: true

require_relative "test_helper"

# The shared fixtures every binding is compared with (see "Golden results, per
# wrapper" in ARCHITECTURE.md).
class GoldenTest < Minitest::Test
  include EvaluatorHelpers

  HEADER, *LINES = File.readlines("#{ROOT}/tests/fixtures/evaluation-golden.jsonl").map { |l| JSON.parse(l) }
  TYPED_HEADER, *TYPED = File.readlines("#{ROOT}/tests/fixtures/typed-golden.jsonl").map { |l| JSON.parse(l) }

  # Configurations of a testbed that is not checked out are skipped.
  def each_golden_config
    by_path = LINES.group_by { |l| l["path"] }.select { |path, _| File.exist?("#{ROOT}/#{path}") }
    by_path.each do |path, lines|
      # Permissive: some of the configurations break the schema on purpose.
      yield path, new_evaluator(File.read("#{ROOT}/#{path}"), permissive: true), lines
    end
    by_path.keys.any? { |path| path.start_with?("testbed/") } ? 1000 : 50
  end

  # The golden file holds the core's reasons and leaves out empty fields.
  def expected(golden, value: golden["value"])
    own_fallback = golden["reason"] == "FALLBACK" && !golden.key?("variant")
    { value: value, variant: golden["variant"], reason: own_fallback ? "DEFAULT" : golden["reason"],
      error_code: golden["errorCode"], error_message: golden["errorMessage"],
      flag_metadata: golden["flagMetadata"] || {} }
  end

  def test_evaluate
    checked = 0
    minimum = each_golden_config do |path, evaluator, lines|
      lines.each do |line|
        context = HEADER["contexts"][line["context"]] || {}
        assert_same expected(line["result"]), evaluator.evaluate(line["flag"], context), "#{path} #{line}"
        checked += 1
      end
    end
    assert_operator checked, :>, minimum
  end

  def test_evaluate_all
    checked = 0
    minimum = each_golden_config do |path, evaluator, lines|
      lines.reject { |l| l["flag"] == HEADER["missingFlag"] }.group_by { |l| l["context"] }.each do |context, of_context|
        want = of_context.to_h { |l| [l["flag"], expected(l["result"])] }
        assert_same want, evaluator.evaluate_all(HEADER["contexts"][context] || {}), path
        checked += want.size
      end
    end
    assert_operator checked, :>, minimum
  end

  def test_typed_methods
    evaluator = new_evaluator(File.read("#{ROOT}/#{TYPED_HEADER["path"]}"), permissive: true)
    assert_operator TYPED.size, :>, 50
    TYPED.each do |line|
      want = line["expected"]
      got = evaluator.public_send("evaluate_#{line["type"]}", line["flag"], {}, line["default"])
      value = want["value"]
      value = value.to_f if line["type"] == "float"
      assert_same expected(want, value: value), got, line
    end
  end
end
