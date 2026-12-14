# frozen_string_literal: true

require "json"
require "minitest/autorun"
require_relative "../lib/flagd_evaluator"

ROOT = File.expand_path("../..", __dir__)

module EvaluatorHelpers
  def new_evaluator(config, **options)
    evaluator = FlagdEvaluator::FlagEvaluator.new(**options)
    result = evaluator.update_state(config.is_a?(String) ? config : config.to_json)
    assert result[:success], result[:error]
    evaluator
  end

  def flag(targeting = nil, variants: { "on" => true, "off" => false }, default: "off", **rest)
    { state: "ENABLED", variants: variants, defaultVariant: default, targeting: targeting, **rest }.compact
  end

  # Like ==, but 1 is not 1.0 (eql? compares the classes of numbers).
  def assert_same(want, got, message = nil)
    assert want.eql?(got), "#{message}\nwant #{want.inspect}\ngot  #{got.inspect}"
  end
end
