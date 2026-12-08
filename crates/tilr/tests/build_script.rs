#[path = "../../build-support/build_script_tests.rs"]
mod build_script_tests;

#[test]
fn every_watched_file_exists_and_the_git_head_is_watched() {
    build_script_tests::assert_git_head_is_watched_and_watched_files_exist();
}
