use std::{env, fs, process};

use ai_memory_adapter::rotate::{
    handoff::render_handoff,
    policy::RotationPolicy,
    state_pack::StatePack,
    store::RotationStore,
    trigger::{evaluate, RotationObservation},
};

struct Args {
    db: String,
    work_item: String,
    session: String,
    policy: String,
    observe: String,
    emit_prompt: Option<String>,
    check: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = env::args().skip(1);
    let mut values = std::collections::HashMap::<String, String>::new();
    let mut check = false;

    while let Some(arg) = args.next() {
        if arg == "--check" {
            check = true;
        } else if arg.starts_with("--") {
            let value = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            values.insert(arg, value);
        } else {
            return Err(format!("unexpected argument: {arg}"));
        }
    }

    let required = |name: &str| {
        values
            .get(name)
            .cloned()
            .ok_or_else(|| format!("{name} is required"))
    };

    Ok(Args {
        db: required("--db")?,
        work_item: required("--work-item")?,
        session: required("--session")?,
        policy: required("--policy")?,
        observe: required("--observe")?,
        emit_prompt: values.get("--emit-prompt").cloned(),
        check,
    })
}

fn run() -> Result<(), (i32, String)> {
    let args = parse_args().map_err(|e| (2, e))?;

    let policy = RotationPolicy::load(&args.policy).map_err(|e| {
        if e.contains("policy_missing") {
            (3, e)
        } else {
            (1, e)
        }
    })?;

    let observation_text = fs::read_to_string(&args.observe).map_err(|e| (1, e.to_string()))?;

    let input: serde_json::Value =
        serde_json::from_str(&observation_text).map_err(|e| (1, e.to_string()))?;

    let observation: RotationObservation = serde_json::from_value(
        input
            .get("observation")
            .cloned()
            .ok_or_else(|| (1, "observation field is required".into()))?,
    )
    .map_err(|e| (1, e.to_string()))?;

    if observation.source_session_id != args.session {
        return Err((1, "source session mismatch".into()));
    }

    let decision = evaluate(Some(&policy), &observation);

    println!("ma-rotate: policy validated");
    println!("ma-rotate: observation validated");
    println!(
        "ma-rotate: decision={}",
        if decision.triggered {
            "triggered"
        } else {
            "not_triggered"
        }
    );

    if !decision.triggered {
        println!(
            "ma-rotate: no rotation; missing_observations={}",
            decision.observations_missing.join(",")
        );
        return Ok(());
    }

    let pack_value = input
        .get("state_pack")
        .cloned()
        .ok_or_else(|| (1, "state_pack field is required".into()))?;

    let pack: StatePack = serde_json::from_value(pack_value).map_err(|e| (1, e.to_string()))?;

    if pack.work_item_id != args.work_item {
        return Err((1, "work_item_id mismatch".into()));
    }

    pack.validate().map_err(|e| (1, e))?;

    if pack.calculate_content_hash().map_err(|e| (1, e))? != pack.content_hash {
        return Err((1, "content_hash mismatch".into()));
    }

    println!("ma-rotate: state pack validated");

    if let Some(prompt_path) = args.emit_prompt.as_deref() {
        let prompt = render_handoff(&pack).map_err(|e| (1, e))?;
        fs::write(prompt_path, prompt).map_err(|e| (1, e.to_string()))?;
        println!("ma-rotate: handoff prompt emitted");
    }

    if args.check {
        println!("ma-rotate: check succeeded");
        return Ok(());
    }

    let runtime = tokio::runtime::Runtime::new().map_err(|e| (1, e.to_string()))?;

    runtime.block_on(async {
        let store = RotationStore::open(&args.db)
            .await
            .map_err(|e| (1, e.to_string()))?;

        let result = store
            .insert_if_absent(&pack)
            .await
            .map_err(|e| (1, e.to_string()))?;

        if !result.complete {
            return Err((1, "state pack remains pending".into()));
        }

        println!(
            "ma-rotate: persisted state_pack_id={}",
            result.state_pack_id
        );
        println!("ma-rotate: complete");
        Ok(())
    })
}

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("ma-rotate: error: {message}");
        process::exit(code);
    }
}
