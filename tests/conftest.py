"""Shared test setup.

Windows: the brain's tests below do not pass on Windows yet. Each one is
skipped there by name, with the reason, so the Windows job stays required and
blocks every other test (never the whole job). Tracked in issue #63 (Windows
and Linux: help wanted) on the public repo. Fix the cause, then delete the line.
"""

from __future__ import annotations

import sys

import pytest

ISSUE = "issue #63"

POSIX_UID = "the ChatGPT plan provider calls os.getuid, so it cannot run on Windows"
POSIX_MODES = "checks POSIX file modes (0700 folders, 0600 files); Windows uses ACLs"
TMP_PATH = "hard-codes /tmp, which Windows does not have"
MAC_KEYS = "confirms a macOS shortcut (cmd+delete); a Windows brain gates Windows key names"
LOOPBACK = "the no-network guard trips on the Windows event loop's loopback socket pair"

WINDOWS_KNOWN_FAILURES: dict[str, str] = {
    # tests/test_bench_client.py
    "tests/test_bench_client.py::test_client_up_closes_the_log_and_reaps_the_child_when_it_never_connects": "starts a shell script as the client; Windows cannot run it directly",
    # tests/test_chatgpt_provider.py
    "tests/test_chatgpt_provider.py::test_a_codex_that_cannot_turn_off_the_shell_is_refused": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_a_hung_turn_times_out_and_is_interrupted": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_app_server_must_prove_no_mcp_server_is_on": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_chatgpt_needs_no_api_key_and_no_model": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_codex_gets_a_trimmed_environment_and_no_api_keys": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_codex_others_can_replace_is_refused": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_doctor_reports_presence_and_sign_in_without_tokens": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_find_codex_uses_trusted_folders_and_never_installs": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_launch_argv_turns_off_tools_and_mcp_servers": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_lines_written_as_text_still_go_to_the_parser": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_login_status_runs_only_the_cli": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_mcp_list_that_cannot_be_read_stops_the_launch": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_one_codex_process_serves_many_turns": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_open_a_new_safari_tab_reaches_a_dry_run_action_on_fixture_app": TMP_PATH,
    "tests/test_chatgpt_provider.py::test_plugin_servers_seen_without_the_disable_flags_would_break_the_launch": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_relative_empty_and_current_folder_path_entries_never_run": "PATH lookup differs on Windows (the current folder and PATHEXT)",
    "tests/test_chatgpt_provider.py::test_shell_attempt_from_stub_fails_closed": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_signed_out_codex_fails_with_the_sign_in_hint": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_stub_process_round_trip_is_locked_down_on_the_wire": POSIX_UID,
    "tests/test_chatgpt_provider.py::test_usual_install_folders_win_over_earlier_path_folders": POSIX_UID,
    # tests/test_data_dir.py
    "tests/test_data_dir.py::test_brain_still_refuses_a_dir_others_could_write": POSIX_MODES,
    "tests/test_data_dir.py::test_brain_tightens_a_dir_others_could_only_read": POSIX_MODES,
    "tests/test_data_dir.py::test_task_store_creates_a_private_data_dir": POSIX_MODES,
    # tests/test_firstrun.py
    "tests/test_firstrun.py::test_cli_live_without_a_terminal_aborts_cleanly": "Windows refuses live input earlier, with its own message about the Esc hooks",
    # tests/test_instant.py
    "tests/test_instant.py::test_again_repeats_the_last_scroll_and_click_uses_the_pointer": LOOPBACK,
    "tests/test_instant.py::test_done_check_scroll_down_text_to_posted_event_under_50_ms_no_network": LOOPBACK,
    "tests/test_instant.py::test_instant_runs_through_gate_and_mode": LOOPBACK,
    "tests/test_instant.py::test_spoken_click_lands_at_the_pointer_from_push_to_talk": LOOPBACK,
    # tests/test_safety_tasks_capture.py
    "tests/test_safety_tasks_capture.py::test_confirmation_cannot_be_split_or_padded": MAC_KEYS,
    "tests/test_safety_tasks_capture.py::test_deny_sees_through_shell_obfuscation_and_multiline_asks": "shell-command rules are written for a POSIX shell; Windows asks instead of denying",
    "tests/test_safety_tasks_capture.py::test_rule_confirm_beats_low_risk": MAC_KEYS,
    "tests/test_safety_tasks_capture.py::test_run_logs_are_owner_only": POSIX_MODES,
    # tests/test_windows_control.py
    "tests/test_windows_control.py::test_windows_serve_and_bridge_end_to_end": "known gap: times out on the hosted Windows runner; needs a real Windows machine",
}


def pytest_collection_modifyitems(config: pytest.Config, items: list[pytest.Item]) -> None:
    if sys.platform != "win32":
        return
    for item in items:
        reason = WINDOWS_KNOWN_FAILURES.get(item.nodeid.split("[", 1)[0].replace("\\", "/"))
        if reason:
            item.add_marker(pytest.mark.skip(reason=f"Windows: {reason} ({ISSUE})"))
