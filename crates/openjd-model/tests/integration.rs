// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// Copyright by contributors to this project.
// SPDX-License-Identifier: (Apache-2.0 OR MIT)

//! Consolidated integration-test binary.
//!
//! Each `tests/integration/test_*.rs` file is included as a module here so
//! cargo links one test executable for this crate instead of one per file.

#[path = "integration/env_params_common.rs"]
mod env_params_common;
#[path = "common/expansion_reference.rs"]
mod expansion_reference;
#[path = "integration/test_actions_and_steps.rs"]
mod test_actions_and_steps;
#[path = "integration/test_attached_environment_resolved_values.rs"]
mod test_attached_environment_resolved_values;
#[path = "integration/test_caller_limits.rs"]
mod test_caller_limits;
#[path = "integration/test_capabilities.rs"]
mod test_capabilities;
#[path = "integration/test_chunk_int.rs"]
mod test_chunk_int;
#[path = "integration/test_chunk_scaling.rs"]
mod test_chunk_scaling;
#[path = "integration/test_combination_expr.rs"]
mod test_combination_expr;
#[path = "integration/test_create_job.rs"]
mod test_create_job;
#[path = "integration/test_embedded.rs"]
mod test_embedded;
#[path = "integration/test_env_params_always_evaluated.rs"]
mod test_env_params_always_evaluated;
#[path = "integration/test_env_params_as_written.rs"]
mod test_env_params_as_written;
#[path = "integration/test_env_params_check_environment_templates.rs"]
mod test_env_params_check_environment_templates;
#[path = "integration/test_env_params_decline.rs"]
mod test_env_params_decline;
#[path = "integration/test_env_params_empty_host_requirements.rs"]
mod test_env_params_empty_host_requirements;
#[path = "integration/test_env_params_env_template_job_params.rs"]
mod test_env_params_env_template_job_params;
#[path = "integration/test_env_params_environment_enable_if.rs"]
mod test_env_params_environment_enable_if;
#[path = "integration/test_env_params_error_order.rs"]
mod test_env_params_error_order;
#[path = "integration/test_env_params_exclusive_group.rs"]
mod test_env_params_exclusive_group;
#[path = "integration/test_env_params_external.rs"]
mod test_env_params_external;
#[path = "integration/test_env_params_host_requirements.rs"]
mod test_env_params_host_requirements;
#[path = "integration/test_env_params_job_creation.rs"]
mod test_env_params_job_creation;
#[path = "integration/test_env_params_known_enable_if.rs"]
mod test_env_params_known_enable_if;
#[path = "integration/test_env_params_known_host_requirements.rs"]
mod test_env_params_known_host_requirements;
#[path = "integration/test_env_params_path_defaults.rs"]
mod test_env_params_path_defaults;
#[path = "integration/test_env_params_range_expr.rs"]
mod test_env_params_range_expr;
#[path = "integration/test_env_params_schema.rs"]
mod test_env_params_schema;
#[path = "integration/test_env_params_scope.rs"]
mod test_env_params_scope;
#[path = "integration/test_env_params_selection_at_job_creation.rs"]
mod test_env_params_selection_at_job_creation;
#[path = "integration/test_env_params_selection_at_validation.rs"]
mod test_env_params_selection_at_validation;
#[path = "integration/test_env_params_statuses.rs"]
mod test_env_params_statuses;
#[path = "integration/test_env_params_unevaluated.rs"]
mod test_env_params_unevaluated;
#[path = "integration/test_env_params_value_length.rs"]
mod test_env_params_value_length;
#[path = "integration/test_environment_template.rs"]
mod test_environment_template;
#[path = "integration/test_error_messages.rs"]
mod test_error_messages;
#[path = "integration/test_expansion_order.rs"]
mod test_expansion_order;
#[path = "integration/test_expansion_order_prop.rs"]
mod test_expansion_order_prop;
#[path = "integration/test_expr_parameters.rs"]
mod test_expr_parameters;
#[path = "integration/test_feature_bundle_1.rs"]
mod test_feature_bundle_1;
#[path = "integration/test_float_number_repr.rs"]
mod test_float_number_repr;
#[path = "integration/test_format_string_scalars.rs"]
mod test_format_string_scalars;
#[path = "integration/test_host_requirements.rs"]
mod test_host_requirements;
#[path = "integration/test_host_scope_literal_paths.rs"]
mod test_host_scope_literal_paths;
#[path = "integration/test_int_64bit_range.rs"]
mod test_int_64bit_range;
#[path = "integration/test_job_cancelation_serde.rs"]
mod test_job_cancelation_serde;
#[path = "integration/test_job_creation_resolved_values.rs"]
mod test_job_creation_resolved_values;
#[path = "integration/test_job_eq_hash.rs"]
mod test_job_eq_hash;
#[path = "integration/test_job_parameters.rs"]
mod test_job_parameters;
#[path = "integration/test_job_step_serde.rs"]
mod test_job_step_serde;
#[path = "integration/test_job_task_parameter_serde.rs"]
mod test_job_task_parameter_serde;
#[path = "integration/test_job_template.rs"]
mod test_job_template;
#[path = "integration/test_let_bindings.rs"]
mod test_let_bindings;
#[path = "integration/test_merge_job_parameters.rs"]
mod test_merge_job_parameters;
#[path = "integration/test_misc_v2023_09.rs"]
mod test_misc_v2023_09;
#[path = "integration/test_model_profile.rs"]
mod test_model_profile;
#[path = "integration/test_param_type_name_case.rs"]
mod test_param_type_name_case;
#[path = "integration/test_parameter_space.rs"]
mod test_parameter_space;
#[path = "integration/test_parse.rs"]
mod test_parse;
#[path = "integration/test_path_param_scope.rs"]
mod test_path_param_scope;
#[path = "integration/test_range_expr.rs"]
mod test_range_expr;
#[path = "integration/test_redacted_env_vars.rs"]
mod test_redacted_env_vars;
#[path = "integration/test_resolved_bindings.rs"]
mod test_resolved_bindings;
#[path = "integration/test_resolved_value_constraints.rs"]
mod test_resolved_value_constraints;
#[path = "integration/test_scope_library_split.rs"]
mod test_scope_library_split;
#[path = "integration/test_simple_action_let.rs"]
mod test_simple_action_let;
#[path = "integration/test_simple_action_validation.rs"]
mod test_simple_action_validation;
#[path = "integration/test_step_dependency_graph.rs"]
mod test_step_dependency_graph;
#[path = "integration/test_step_param_space_iter.rs"]
mod test_step_param_space_iter;
#[path = "integration/test_template_posix_paths.rs"]
mod test_template_posix_paths;
#[path = "integration/test_template_public_api.rs"]
mod test_template_public_api;
#[path = "integration/test_template_variables.rs"]
mod test_template_variables;
#[path = "integration/test_template_windows_paths.rs"]
mod test_template_windows_paths;
#[path = "integration/test_wrap_actions.rs"]
mod test_wrap_actions;
#[path = "integration/test_yaml_parser_budgets.rs"]
mod test_yaml_parser_budgets;
