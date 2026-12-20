//! End-to-end tests of the SQLite store through the public traits.

use ruflow_core::store::*;
use ruflow_core::*;
use ruflow_store::SqliteStore;

fn store() -> (tempfile::TempDir, SqliteStore) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mlflow.db");
    let s =
        SqliteStore::open(&format!("sqlite:///{}", db.display()), "mlflow-artifacts:/").unwrap();
    (dir, s)
}

#[test]
fn default_experiment_exists() {
    let (_d, s) = store();
    let e = s.get_experiment("0").unwrap();
    assert_eq!(e.name, "Default");
    assert_eq!(e.artifact_location.as_deref(), Some("mlflow-artifacts:/0"));
}

#[test]
fn experiment_lifecycle() {
    let (_d, s) = store();
    let id = s
        .create_experiment("exp", None, &[KeyValue::new("team", "ml")])
        .unwrap();
    assert_eq!(id, "1");
    let e = s.get_experiment(&id).unwrap();
    assert_eq!(e.artifact_location.as_deref(), Some("mlflow-artifacts:/1"));
    assert_eq!(e.tag("team"), Some("ml"));
    let err = s.create_experiment("exp", None, &[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::ResourceAlreadyExists);
    s.rename_experiment(&id, "exp2").unwrap();
    assert!(s.get_experiment_by_name("exp2").unwrap().is_some());
    s.delete_experiment(&id).unwrap();
    let page = s.search_experiments(&SearchExperiments::default()).unwrap();
    assert_eq!(page.items.len(), 1);
    let page = s
        .search_experiments(&SearchExperiments {
            view: ViewType::All,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 2);
    s.restore_experiment(&id).unwrap();
    let page = s
        .search_experiments(&SearchExperiments {
            filter: "name LIKE 'exp%' AND tags.team = 'ml'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        s.get_experiment("99").unwrap_err().code,
        ErrorCode::ResourceDoesNotExist
    );
}

#[test]
fn runs_metrics_params_search() {
    let (_d, s) = store();
    let exp = s.create_experiment("e", None, &[]).unwrap();
    let mut ids = vec![];
    for i in 0..3 {
        let r = s
            .create_run(
                &exp,
                Some("me"),
                Some(1000 + i),
                &[],
                Some(&format!("run-{i}")),
            )
            .unwrap();
        assert_eq!(
            r.info.run_name.as_deref(),
            Some(format!("run-{i}").as_str())
        );
        assert_eq!(r.tag(tags::RUN_NAME), Some(format!("run-{i}").as_str()));
        let id = r.info.run_id.clone();
        s.log_batch(
            &id,
            &(0..5)
                .map(|st| Metric::new("loss", 1.0 / (st + 1 + i) as f64, 10 + st, st))
                .collect::<Vec<_>>(),
            &[
                KeyValue::new("lr", format!("0.0{}", i + 1)),
                KeyValue::new("opt", "adam"),
            ],
            &[KeyValue::new("stage", "dev")],
        )
        .unwrap();
        ids.push(id);
    }
    // latest metric is the max step
    let r = s.get_run(&ids[0]).unwrap();
    assert_eq!(r.metric("loss").unwrap().step, 4);
    assert!((r.metric("loss").unwrap().value - 0.2).abs() < 1e-12);
    // param immutability
    let err = s.log_param(&ids[0], &KeyValue::new("lr", "9")).unwrap_err();
    assert!(err.message.contains("Changing param values is not allowed"));
    s.log_param(&ids[0], &KeyValue::new("lr", "0.01")).unwrap();
    // search + order
    let page = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            filter: "metrics.loss < 0.19 and params.opt = 'adam'".into(),
            order_by: vec!["metrics.loss ASC".into()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[0].info.run_id, ids[2]);
    // default order: start_time desc
    let page = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items[0].info.run_id, ids[2]);
    // pagination
    let p1 = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            max_results: Some(2),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(p1.items.len(), 2);
    let p2 = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            max_results: Some(2),
            page_token: p1.next_page_token.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(p2.items.len(), 1);
    assert!(p2.next_page_token.is_none());
    // attribute filters
    let page = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            filter: "attributes.run_name IN ('run-0', 'run-2') and tags.stage != 'prod' and params.missing IS NULL".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 2);
    // history
    let h = s.get_metric_history(&ids[1], "loss", None, None).unwrap();
    assert_eq!(h.items.len(), 5);
    let b = s
        .get_metric_history_bulk_interval(&ids, "loss", None, None, Some(2))
        .unwrap();
    assert_eq!(b.len(), 6); // first+last of each run
                            // update + delete/restore
    let info = s
        .update_run_info(&ids[0], Some("FINISHED"), Some(2000), Some("renamed"))
        .unwrap();
    assert_eq!(info.status, "FINISHED");
    assert_eq!(info.run_name.as_deref(), Some("renamed"));
    s.delete_run(&ids[0]).unwrap();
    assert_eq!(
        s.search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            ..Default::default()
        })
        .unwrap()
        .items
        .len(),
        2
    );
    assert!(s.log_metric(&ids[0], &Metric::new("x", 1.0, 1, 0)).is_err());
    s.restore_run(&ids[0]).unwrap();
    // NaN / inf round trip
    s.log_metric(&ids[0], &Metric::new("weird", f64::NAN, 5, 0))
        .unwrap();
    s.log_metric(&ids[0], &Metric::new("big", f64::INFINITY, 5, 0))
        .unwrap();
    let r = s.get_run(&ids[0]).unwrap();
    assert!(r.metric("weird").unwrap().value.is_nan());
    assert!(r.metric("big").unwrap().value.is_infinite());
}

#[test]
fn datasets_and_logged_models() {
    let (_d, s) = store();
    let exp = s.create_experiment("e", None, &[]).unwrap();
    let r = s.create_run(&exp, None, None, &[], None).unwrap();
    let id = r.info.run_id.clone();
    let ds = DatasetInput {
        tags: vec![InputTag {
            key: "mlflow.data.context".into(),
            value: "training".into(),
        }],
        dataset: Dataset {
            name: "train".into(),
            digest: "abc".into(),
            source_type: "s3".into(),
            source: "{}".into(),
            ..Default::default()
        },
    };
    s.log_inputs(&id, std::slice::from_ref(&ds), &[]).unwrap();
    s.log_inputs(&id, &[ds], &[]).unwrap(); // idempotent
    let r = s.get_run(&id).unwrap();
    assert_eq!(r.inputs.dataset_inputs.len(), 1);
    assert_eq!(r.inputs.dataset_inputs[0].context(), Some("training"));
    let page = s
        .search_runs(&SearchRuns {
            experiment_ids: vec![exp.clone()],
            filter: "datasets.context = 'training'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        s.search_datasets(std::slice::from_ref(&exp)).unwrap().len(),
        1
    );

    let m = s
        .create_logged_model(&CreateLoggedModel {
            experiment_id: exp.clone(),
            name: Some("model".into()),
            source_run_id: Some(id.clone()),
            params: vec![KeyValue::new("alpha", "0.1")],
            ..Default::default()
        })
        .unwrap();
    assert!(m.info.model_id.starts_with("m-"));
    assert_eq!(m.info.status, "LOGGED_MODEL_PENDING");
    let m = s
        .finalize_logged_model(&m.info.model_id, LoggedModelStatus::Ready)
        .unwrap();
    assert_eq!(m.info.status, "LOGGED_MODEL_READY");
    let mut metric = Metric::new("score", 0.9, 1, 0);
    metric.model_id = Some(m.info.model_id.clone());
    s.log_metric(&id, &metric).unwrap();
    s.log_outputs(
        &id,
        &[ModelOutput {
            model_id: m.info.model_id.clone(),
            step: 0,
        }],
    )
    .unwrap();
    let got = s.get_logged_model(&m.info.model_id).unwrap();
    assert_eq!(got.data.metrics.len(), 1);
    assert_eq!(got.data.params.len(), 1);
    let page = s
        .search_logged_models(&SearchLoggedModels {
            experiment_ids: vec![exp.clone()],
            filter: "metrics.score > 0.5 AND status = 'READY' AND params.alpha = '0.1'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(s.get_run(&id).unwrap().outputs.model_outputs.len(), 1);
}

#[test]
fn registry_flow() {
    let (_d, s) = store();
    let rm = s
        .create_registered_model("my-model", &[KeyValue::new("o", "x")], Some("desc"))
        .unwrap();
    assert_eq!(rm.name, "my-model");
    assert!(s.create_registered_model("my-model", &[], None).is_err());
    let mv = s
        .create_model_version(&CreateModelVersion {
            name: "my-model".into(),
            source: "runs:/abc/model".into(),
            run_id: Some("abc".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(mv.version, "1");
    assert_eq!(mv.current_stage.as_deref(), Some("None"));
    s.set_registered_model_alias("my-model", "champion", "1")
        .unwrap();
    assert_eq!(
        s.get_model_version_by_alias("my-model", "champion")
            .unwrap()
            .version,
        "1"
    );
    let mv = s
        .transition_model_version_stage("my-model", "1", "staging", false)
        .unwrap();
    assert_eq!(mv.current_stage.as_deref(), Some("Staging"));
    assert_eq!(mv.aliases, vec!["champion".to_string()]);
    s.set_model_version_tag("my-model", "1", &KeyValue::new("t", "1"))
        .unwrap();
    let rm = s.get_registered_model("my-model").unwrap();
    assert_eq!(rm.latest_versions.len(), 1);
    assert_eq!(rm.aliases.len(), 1);
    let page = s
        .search_registered_models(&SearchRegistry {
            filter: "name LIKE 'my%'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    // prompt exclusion like the Python client filter
    s.create_registered_model(
        "a-prompt",
        &[KeyValue::new("mlflow.prompt.is_prompt", "true")],
        None,
    )
    .unwrap();
    let page = s
        .search_registered_models(&SearchRegistry {
            filter: "tag.`mlflow.prompt.is_prompt` != 'true'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let page = s
        .search_registered_models(&SearchRegistry {
            filter: "tags.`mlflow.prompt.is_prompt` = 'true'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items[0].name, "a-prompt");
    let page = s
        .search_model_versions(&SearchRegistry {
            filter: "name='my-model' and tags.t = '1'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let rm = s.rename_registered_model("my-model", "my-model2").unwrap();
    assert_eq!(rm.latest_versions[0].name, "my-model2");
    assert_eq!(s.get_model_version("my-model2", "1").unwrap().tags.len(), 1);
    let v2 = s
        .create_model_version(&CreateModelVersion {
            name: "my-model2".into(),
            source: "x".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(v2.version, "2");
    s.delete_model_version("my-model2", "2").unwrap();
    let v3 = s
        .create_model_version(&CreateModelVersion {
            name: "my-model2".into(),
            source: "x".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(v3.version, "3"); // monotonic
    assert_eq!(
        s.get_latest_versions("my-model2", &["None".into()])
            .unwrap()[0]
            .version,
        "3"
    );
    s.delete_registered_model("my-model2").unwrap();
    assert!(s.get_registered_model("my-model2").is_err());
}

#[test]
fn traces() {
    let (_d, s) = store();
    let exp = s.create_experiment("e", None, &[]).unwrap();
    let mut info = TraceInfo {
        trace_id: "tr-abc".into(),
        trace_location: TraceLocation::experiment(&exp),
        request_time: Some("2026-12-20T09:46:59.061Z".into()),
        execution_duration: Some("0.5s".into()),
        state: "OK".into(),
        request_preview: Some("{\"x\": 3}".into()),
        ..Default::default()
    };
    info.tags.insert("mlflow.traceName".into(), "f".into());
    info.trace_metadata
        .insert("mlflow.user".into(), "me".into());
    let got = s.start_trace(&info).unwrap();
    assert_eq!(got.execution_duration.as_deref(), Some("0.5s"));
    assert!(got.tags.contains_key("mlflow.artifactLocation"));
    s.log_spans(
        &exp,
        &[SpanRecord {
            trace_id: "tr-abc".into(),
            span_id: "s1".into(),
            name: "f".into(),
            span_type: "UNKNOWN".into(),
            status: "OK".into(),
            start_time_unix_nano: 1,
            end_time_unix_nano: Some(2),
            content: "{}".into(),
            ..Default::default()
        }],
    )
    .unwrap();
    let t = s.get_trace("tr-abc").unwrap();
    assert_eq!(t.spans.len(), 1);
    let page = s
        .search_traces(&SearchTraces {
            experiment_ids: vec![exp.clone()],
            filter: "tags.`mlflow.traceName` = 'f' and status = 'OK'".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    s.set_trace_tag("tr-abc", "k", "v").unwrap();
    s.delete_trace_tag("tr-abc", "k").unwrap();
    assert_eq!(
        s.delete_traces(&exp, None, None, &["tr-abc".into()])
            .unwrap(),
        1
    );
    assert!(s.get_trace_info("tr-abc").is_err());
}
