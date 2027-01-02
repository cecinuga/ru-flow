//! `tracking_uri` for addresses that don't depend on the working folder.

use ruflow_client::MlflowClient;

/// Everything here has to come back unchanged, `%20` too: MLflow doesn't decode it.
const ODD_FOLDER: &str = if cfg!(windows) {
    "Ada's déjà vu 100%20"
} else {
    r#"Ada's "déjà" \ vu 100%20"#
};

/// A new folder with an odd name, as it is written in an address.
fn odd_folder(dir: &tempfile::TempDir) -> String {
    let folder = dir.path().join(ODD_FOLDER);
    std::fs::create_dir(&folder).unwrap();
    let folder = folder.to_str().unwrap();
    if cfg!(windows) {
        folder.replace('\\', "/")
    } else {
        folder.to_string()
    }
}

// Guard: also passes before the fix.
#[test]
fn an_absolute_address_stays_the_same() {
    let dir = tempfile::tempdir().unwrap();
    let uri = format!("sqlite:///{}/mlflow.db", odd_folder(&dir));
    let client = MlflowClient::new(Some(&uri)).unwrap();
    assert_eq!(client.tracking_uri, uri);
    assert!(dir.path().join(ODD_FOLDER).join("mlflow.db").is_file());
}

// Guard: also passes before the fix.
#[cfg(unix)]
#[test]
fn a_link_in_an_absolute_address_is_not_resolved() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("disk/data")).unwrap();
    std::os::unix::fs::symlink("disk/data", dir.path().join("link")).unwrap();
    // The parent of the link's target, so `link/..` can't be shortened either.
    let uri = format!("sqlite:///{}/link/../mlflow.db", dir.path().display());
    let client = MlflowClient::new(Some(&uri)).unwrap();
    assert_eq!(client.tracking_uri, uri);
    assert!(dir.path().join("disk/mlflow.db").is_file());
}

/// `local` also takes a path, which `new` refuses.
#[test]
fn a_path_becomes_an_address() {
    let dir = tempfile::tempdir().unwrap();
    let path = format!("{}/mlflow.db", odd_folder(&dir));
    let client = MlflowClient::local(&path, None).unwrap();
    assert_eq!(client.tracking_uri, format!("sqlite:///{path}"));
    client
        .tracking
        .create_experiment("mine", None, &[])
        .unwrap();
    let again = MlflowClient::new(Some(&client.tracking_uri)).unwrap();
    let found = again.tracking.get_experiment_by_name("mine").unwrap();
    assert!(found.is_some());
}

#[cfg(windows)]
#[test]
fn windows_addresses_have_forward_slashes() {
    let dir = tempfile::tempdir().unwrap();
    let folder = odd_folder(&dir);
    let uri = format!("sqlite:///{}\\mlflow.db", folder.replace('/', "\\"));
    let client = MlflowClient::new(Some(&uri)).unwrap();
    assert_eq!(client.tracking_uri, format!("sqlite:///{folder}/mlflow.db"));
}

// Guard: also passes before the fix.
#[test]
fn the_address_of_a_server_stays_the_same() {
    for uri in [
        "http://localhost:5000",
        "https://ada:p%40ss@example.com/team/../mlflow/",
    ] {
        let client = MlflowClient::new(Some(uri)).unwrap();
        assert_eq!(client.tracking_uri, uri);
    }
}
