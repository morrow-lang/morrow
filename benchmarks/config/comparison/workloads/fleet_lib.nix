# Pure Nix implementation of the derived multi-layer fleet configuration planner.
# Uses O(N log N) builtins (listToAttrs, attrNames, attrValues, groupBy, sort, foldl')
# to avoid quadratic list concatenation.

let
  check = cond: msg: if cond then true else builtins.throw msg;

  isPort = x: builtins.isInt x && x >= 1 && x <= 65535;
  isPositive = x: builtins.isInt x && x >= 1;
  isMemoryMb = x: builtins.isInt x && x >= 64 && x <= 65536;
  isTier = x: x == "edge" || x == "api" || x == "worker";

  checkKeys = allowed: ctx: attrs:
    let
      bad = builtins.filter (k: !(allowed ? ${k})) (builtins.attrNames attrs);
    in
    if bad == [] then true
    else builtins.throw "${ctx}: unknown key ${builtins.head bad}";

  allowedRoot = { config = true; };
  allowedConfig = { network = true; policy = true; services = true; overrides = true; };
  allowedNetwork = { region = true; domain = true; ingressPort = true; extraPorts = true; };
  allowedPolicy = { requireTls = true; minReplicas = true; defaultMemoryMb = true; basePackages = true; };
  allowedService = { name = true; tier = true; enabled = true; public = true; port = true; replicas = true; memoryMb = true; };
  allowedOverride = { name = true; enabled = true; public = true; port = true; replicas = true; memoryMb = true; };

  defaultNetwork = {
    region = "us-east-1";
    domain = "local.example";
    ingressPort = 8080;
    extraPorts = [];
  };

  defaultPolicy = {
    requireTls = false;
    minReplicas = 1;
    defaultMemoryMb = 256;
    basePackages = [ "ca-certificates" ];
  };

  mergeLayer = acc: layer:
    let
      _0 = check (builtins.isAttrs layer) "layer must be an object";
      _1 = checkKeys allowedRoot "layer" layer;
      cfg = layer.config or {};
      _2 = check (builtins.isAttrs cfg) "config must be an object";
      _3 = checkKeys allowedConfig "config" cfg;
      netPatch = cfg.network or {};
      _4 = check (builtins.isAttrs netPatch) "config.network must be an object";
      _5 = checkKeys allowedNetwork "config.network" netPatch;
      polPatch = cfg.policy or {};
      _6 = check (builtins.isAttrs polPatch) "config.policy must be an object";
      _7 = checkKeys allowedPolicy "config.policy" polPatch;
    in
    assert _0 && _1 && _2 && _3 && _4 && _5 && _6 && _7;
    {
      network = acc.network // netPatch;
      policy = acc.policy // polPatch;
      services = if cfg ? services then cfg.services else acc.services;
      overrides = if cfg ? overrides then cfg.overrides else acc.overrides;
    };

  evaluate = layers:
    let
      composed = builtins.foldl' mergeLayer {
        network = defaultNetwork;
        policy = defaultPolicy;
        services = [];
        overrides = [];
      } layers;

      net = composed.network;
      pol = composed.policy;
      services = composed.services;
      overrides = composed.overrides;

      _netOk =
        check (builtins.isString net.region) "network.region must be string"
        && check (builtins.isString net.domain) "network.domain must be string"
        && check (isPort net.ingressPort) "network.ingressPort must be between 1 and 65535"
        && check (builtins.isList net.extraPorts) "network.extraPorts must be list"
        && builtins.all (p: check (isPort p) "network.extraPorts entry must be between 1 and 65535") net.extraPorts;

      _polOk =
        check (builtins.isBool pol.requireTls) "policy.requireTls must be bool"
        && check (isPositive pol.minReplicas) "policy.minReplicas must be >= 1"
        && check (isMemoryMb pol.defaultMemoryMb) "policy.defaultMemoryMb must be between 64 and 65536"
        && check (builtins.isList pol.basePackages) "policy.basePackages must be list"
        && builtins.all (p: check (builtins.isString p) "policy.basePackages entry must be string") pol.basePackages;

      _listsOk =
        check (builtins.isList services) "config.services must be list"
        && check (builtins.isList overrides) "config.overrides must be list";

      validateOverride = ov:
        let
          _k = check (builtins.isAttrs ov) "override must be object"
            && checkKeys allowedOverride "override" ov
            && check (ov ? name && builtins.isString ov.name && ov.name != "") "override name must be non-empty";
          enabled = ov.enabled or null;
          public = ov.public or null;
          port = ov.port or null;
          replicas = ov.replicas or null;
          memoryMb = ov.memoryMb or null;
          _v = check (enabled == null || builtins.isBool enabled) "override ${ov.name}: invalid enabled"
            && check (public == null || builtins.isBool public) "override ${ov.name}: invalid public"
            && check (port == null || isPort port) "override ${ov.name}: invalid port"
            && check (replicas == null || isPositive replicas) "override ${ov.name}: replicas must be >= 1"
            && check (memoryMb == null || isMemoryMb memoryMb) "override ${ov.name}: memoryMb must be between 64 and 65536";
        in
        assert _k && _v;
        {
          name = ov.name;
          value = {
            inherit enabled public port replicas memoryMb;
          };
        };

      ovEntries = map validateOverride overrides;
      ovMap = builtins.listToAttrs ovEntries;
      _ovUnique = check (builtins.length (builtins.attrNames ovMap) == builtins.length overrides)
        "duplicate override name";

      validateAndResolve = svc:
        let
          _k = check (builtins.isAttrs svc) "service must be object"
            && checkKeys allowedService "service" svc
            && check (svc ? name && builtins.isString svc.name && svc.name != "") "service name must be non-empty"
            && check (svc ? tier && builtins.isString svc.tier && isTier svc.tier) "service ${svc.name}: unknown tier";
          baseEnabled = if svc ? enabled then svc.enabled else true;
          basePublic = if svc ? public then svc.public else false;
          basePort = if svc ? port then svc.port else 8080;
          baseReplicas = if svc ? replicas then svc.replicas else 1;
          baseMemoryMb = svc.memoryMb or null;
          _b = check (builtins.isBool baseEnabled) "service ${svc.name}: invalid enabled"
            && check (builtins.isBool basePublic) "service ${svc.name}: invalid public"
            && check (isPort basePort) "service ${svc.name}: invalid port"
            && check (isPositive baseReplicas) "service ${svc.name}: invalid replicas"
            && check (baseMemoryMb == null || isMemoryMb baseMemoryMb) "service ${svc.name}: invalid memoryMb";

          ov = ovMap.${svc.name} or null;
          effEnabled = if ov != null && ov.enabled != null then ov.enabled else baseEnabled;
          effPublic = if ov != null && ov.public != null then ov.public else basePublic;
          effPort = if ov != null && ov.port != null then ov.port else basePort;
          effReplicas = if ov != null && ov.replicas != null then ov.replicas else baseReplicas;
          effMem =
            if ov != null && ov.memoryMb != null then ov.memoryMb
            else if baseMemoryMb != null then baseMemoryMb
            else pol.defaultMemoryMb;

          _rule = check (!(effPublic && !effEnabled)) "service ${svc.name}: public requires enabled";
          finalReplicas =
            if svc.tier != "worker" && effReplicas < pol.minReplicas then pol.minReplicas
            else effReplicas;
          scheme = if pol.requireTls && effPublic then "https" else "http";
          totalMem = finalReplicas * effMem;
        in
        assert _k && _b && _rule;
        {
          name = svc.name;
          value = {
            enabled = effEnabled;
            record = {
              name = svc.name;
              tier = svc.tier;
              public = effPublic;
              port = effPort;
              replicas = finalReplicas;
              memoryMb = effMem;
              totalMemoryMb = totalMem;
              endpoint = "${scheme}://${svc.name}.${net.domain}:${toString effPort}";
            };
          };
        };

      svcEntries = map validateAndResolve services;
      svcMap = builtins.listToAttrs svcEntries;
      _svcUnique = check (builtins.length (builtins.attrNames svcMap) == builtins.length services)
        "duplicate service name";
      _ovTargetsOk = builtins.all
        (name: check (svcMap ? ${name}) "override targets unknown service ${name}")
        (builtins.attrNames ovMap);

      # attrValues returns entries sorted lexicographically by service name in C++.
      allSorted = builtins.attrValues svcMap;
      enabledItems = builtins.filter (x: x.enabled) allSorted;
      resolvedServices = map (x: x.record) enabledItems;

      enabledCount = builtins.length resolvedServices;
      disabledCount = (builtins.length allSorted) - enabledCount;
      publicServices = builtins.filter (s: s.public) resolvedServices;
      publicCount = builtins.length publicServices;
      edgeCount = builtins.length (builtins.filter (s: s.tier == "edge") resolvedServices);
      apiCount = builtins.length (builtins.filter (s: s.tier == "api") resolvedServices);
      workerCount = builtins.length (builtins.filter (s: s.tier == "worker") resolvedServices);
      totalReplicas = builtins.foldl' (acc: s: acc + s.replicas) 0 resolvedServices;
      totalMemoryMb = builtins.foldl' (acc: s: acc + s.totalMemoryMb) 0 resolvedServices;

      rawPorts =
        net.extraPorts
        ++ (if publicCount > 0 then [ net.ingressPort ] else [])
        ++ map (s: s.port) publicServices;
      firewallPorts = builtins.sort (a: b: a < b)
        (map builtins.head (builtins.attrValues (builtins.groupBy toString rawPorts)));

      rawPackages =
        pol.basePackages
        ++ (if publicCount > 0 then [ "nginx" ] else [])
        ++ (if workerCount > 0 then [ "worker-runtime" ] else [])
        ++ (if pol.requireTls then [ "tls-certs" ] else []);
      packages = builtins.attrNames (builtins.listToAttrs (map (p: { name = p; value = null; }) rawPackages));
    in
    assert _netOk && _polOk && _listsOk && _ovUnique && _svcUnique && _ovTargetsOk;
    {
      region = net.region;
      domain = net.domain;
      inherit firewallPorts packages;
      services = resolvedServices;
      summary = {
        inherit
          enabledCount
          disabledCount
          publicCount
          edgeCount
          apiCount
          workerCount
          totalReplicas
          totalMemoryMb;
      };
    };
in
evaluate
