# frozen_string_literal: true

require_relative "flagd_evaluator/flagd_evaluator"

module FlagdEvaluator
  # The standard reasons; a rule's `resolve` can give any other.
  module Reason
    STATIC = "STATIC"
    DEFAULT = "DEFAULT"
    TARGETING_MATCH = "TARGETING_MATCH"
    DISABLED = "DISABLED"
    ERROR = "ERROR"
  end
end
