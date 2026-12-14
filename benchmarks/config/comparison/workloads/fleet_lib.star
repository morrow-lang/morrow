# Pure Starlark implementation of the derived multi-layer fleet configuration planner.

_ALLOWED_ROOT = {"config": True}
_ALLOWED_CONFIG = {"network": True, "policy": True, "services": True, "overrides": True}
_ALLOWED_NETWORK = {"region": True, "domain": True, "ingressPort": True, "extraPorts": True}
_ALLOWED_POLICY = {"requireTls": True, "minReplicas": True, "defaultMemoryMb": True, "basePackages": True}
_ALLOWED_SERVICE = {"name": True, "tier": True, "enabled": True, "public": True, "port": True, "replicas": True, "memoryMb": True}
_ALLOWED_OVERRIDE = {"name": True, "enabled": True, "public": True, "port": True, "replicas": True, "memoryMb": True}
_ALLOWED_TIERS = {"edge": True, "api": True, "worker": True}

def _check_keys(d, allowed, ctx):
    if type(d) != "dict":
        fail("%s must be an object" % ctx)
    for k in d:
        if k not in allowed:
            fail("%s: unknown key %s" % (ctx, k))

def _check_port(v, ctx):
    if type(v) != "int" or v < 1 or v > 65535:
        fail("%s must be an integer between 1 and 65535" % ctx)

def _check_positive(v, ctx):
    if type(v) != "int" or v < 1:
        fail("%s must be an integer >= 1" % ctx)

def _check_memory(v, ctx):
    if type(v) != "int" or v < 64 or v > 65536:
        fail("%s must be an integer between 64 and 65536" % ctx)

def _sorted_unique(items):
    seen = {}
    for x in items:
        seen[x] = True
    return sorted(seen.keys())

def evaluate_layers(layers):
    net = {
        "region": "us-east-1",
        "domain": "local.example",
        "ingressPort": 8080,
        "extraPorts": [],
    }
    pol = {
        "requireTls": False,
        "minReplicas": 1,
        "defaultMemoryMb": 256,
        "basePackages": ["ca-certificates"],
    }
    services = []
    overrides = []

    for layer in layers:
        _check_keys(layer, _ALLOWED_ROOT, "layer")
        cfg = layer.get("config")
        if cfg == None:
            continue
        _check_keys(cfg, _ALLOWED_CONFIG, "config")
        if "network" in cfg:
            np = cfg["network"]
            _check_keys(np, _ALLOWED_NETWORK, "config.network")
            for k, v in np.items():
                net[k] = v
        if "policy" in cfg:
            pp = cfg["policy"]
            _check_keys(pp, _ALLOWED_POLICY, "config.policy")
            for k, v in pp.items():
                pol[k] = v
        if "services" in cfg:
            services = cfg["services"]
        if "overrides" in cfg:
            overrides = cfg["overrides"]

    if type(net["region"]) != "string":
        fail("network.region must be string")
    if type(net["domain"]) != "string":
        fail("network.domain must be string")
    _check_port(net["ingressPort"], "network.ingressPort")
    if type(net["extraPorts"]) != "list":
        fail("network.extraPorts must be list")
    for p in net["extraPorts"]:
        _check_port(p, "network.extraPorts entry")

    if type(pol["requireTls"]) != "bool":
        fail("policy.requireTls must be bool")
    _check_positive(pol["minReplicas"], "policy.minReplicas")
    _check_memory(pol["defaultMemoryMb"], "policy.defaultMemoryMb")
    if type(pol["basePackages"]) != "list":
        fail("policy.basePackages must be list")
    for pkg in pol["basePackages"]:
        if type(pkg) != "string":
            fail("policy.basePackages entry must be string")

    if type(services) != "list":
        fail("config.services must be list")
    if type(overrides) != "list":
        fail("config.overrides must be list")

    ov_map = {}
    for ov in overrides:
        _check_keys(ov, _ALLOWED_OVERRIDE, "override")
        name = ov.get("name")
        if type(name) != "string" or name == "":
            fail("override name must be non-empty string")
        if name in ov_map:
            fail("duplicate override for service %s" % name)
        if ov.get("enabled") != None and type(ov["enabled"]) != "bool":
            fail("override %s: invalid enabled" % name)
        if ov.get("public") != None and type(ov["public"]) != "bool":
            fail("override %s: invalid public" % name)
        if ov.get("port") != None:
            _check_port(ov["port"], "override %s.port" % name)
        if ov.get("replicas") != None:
            _check_positive(ov["replicas"], "override %s.replicas" % name)
        if ov.get("memoryMb") != None:
            _check_memory(ov["memoryMb"], "override %s.memoryMb" % name)
        ov_map[name] = ov

    seen_svcs = {}
    resolved = []
    firewall = list(net["extraPorts"])

    enabled_count = 0
    disabled_count = 0
    public_count = 0
    edge_count = 0
    api_count = 0
    worker_count = 0
    total_replicas = 0
    total_memory_mb = 0

    domain = net["domain"]
    min_replicas = pol["minReplicas"]
    default_mem = pol["defaultMemoryMb"]
    require_tls = pol["requireTls"]

    for svc in services:
        _check_keys(svc, _ALLOWED_SERVICE, "service")
        name = svc.get("name")
        if type(name) != "string" or name == "":
            fail("service name must be non-empty string")
        if name in seen_svcs:
            fail("duplicate service %s" % name)
        seen_svcs[name] = True

        tier = svc.get("tier")
        if type(tier) != "string" or tier not in _ALLOWED_TIERS:
            fail("service %s: unknown tier %s" % (name, tier))

        eff_enabled = svc.get("enabled", True)
        eff_public = svc.get("public", False)
        eff_port = svc.get("port", 8080)
        eff_replicas = svc.get("replicas", 1)
        base_mem = svc.get("memoryMb", None)

        if type(eff_enabled) != "bool":
            fail("service %s: invalid enabled" % name)
        if type(eff_public) != "bool":
            fail("service %s: invalid public" % name)
        _check_port(eff_port, "service %s.port" % name)
        _check_positive(eff_replicas, "service %s.replicas" % name)
        if base_mem != None:
            _check_memory(base_mem, "service %s.memoryMb" % name)
            eff_mem = base_mem
        else:
            eff_mem = default_mem

        ov = ov_map.get(name)
        if ov != None:
            if ov.get("enabled") != None:
                eff_enabled = ov["enabled"]
            if ov.get("public") != None:
                eff_public = ov["public"]
            if ov.get("port") != None:
                eff_port = ov["port"]
            if ov.get("replicas") != None:
                eff_replicas = ov["replicas"]
            if ov.get("memoryMb") != None:
                eff_mem = ov["memoryMb"]

        if eff_public and not eff_enabled:
            fail("service %s: public requires enabled" % name)

        if not eff_enabled:
            disabled_count += 1
            continue

        final_replicas = min_replicas if (tier != "worker" and eff_replicas < min_replicas) else eff_replicas
        scheme = "https" if (require_tls and eff_public) else "http"
        svc_total_mem = final_replicas * eff_mem

        enabled_count += 1
        total_replicas += final_replicas
        total_memory_mb += svc_total_mem

        if eff_public:
            public_count += 1
            firewall.append(eff_port)
        if tier == "edge":
            edge_count += 1
        elif tier == "api":
            api_count += 1
        else:
            worker_count += 1

        resolved.append({
            "name": name,
            "tier": tier,
            "public": eff_public,
            "port": eff_port,
            "replicas": final_replicas,
            "memoryMb": eff_mem,
            "totalMemoryMb": svc_total_mem,
            "endpoint": "%s://%s.%s:%d" % (scheme, name, domain, eff_port),
        })

    for ov_name in ov_map:
        if ov_name not in seen_svcs:
            fail("override targets unknown service %s" % ov_name)

    if public_count > 0:
        firewall.append(net["ingressPort"])

    pkgs = list(pol["basePackages"])
    if public_count > 0:
        pkgs.append("nginx")
    if worker_count > 0:
        pkgs.append("worker-runtime")
    if require_tls:
        pkgs.append("tls-certs")

    resolved_sorted = sorted(resolved, key = lambda s: s["name"])
    return {
        "region": net["region"],
        "domain": domain,
        "firewallPorts": _sorted_unique(firewall),
        "packages": _sorted_unique(pkgs),
        "services": resolved_sorted,
        "summary": {
            "enabledCount": enabled_count,
            "disabledCount": disabled_count,
            "publicCount": public_count,
            "edgeCount": edge_count,
            "apiCount": api_count,
            "workerCount": worker_count,
            "totalReplicas": total_replicas,
            "totalMemoryMb": total_memory_mb,
        },
    }

def evaluate_json_layers(base_json, prod_json, node_json):
    return evaluate_layers([
        json.decode(base_json),
        json.decode(prod_json),
        json.decode(node_json),
    ])
