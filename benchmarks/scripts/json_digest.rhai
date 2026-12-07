fn digest(text) {
    let cfg = parse_json(text);
    cfg.jobs *= 2;
    if cfg.musl {
        cfg.features.push("static");
    }
    config_digest(cfg.name, cfg.version, cfg.features, cfg.jobs, cfg.musl)
}
