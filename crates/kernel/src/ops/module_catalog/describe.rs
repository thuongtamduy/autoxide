//! Builds the registry entry of one module from its manifest and what it registered in `start` (split out of
//! `module_catalog.rs` by responsibility, code moved only).

use super::*;

impl ModuleInfo {
    pub(super) fn describe(
        module: &crate::module::Loaded,
        position: usize,
        migrations: Vec<String>,
    ) -> Self {
        let name = module.name();
        let mut languages: Vec<String> = module
            .manifest()
            .translations
            .into_iter()
            .map(|(language, _)| language.to_owned())
            .collect();
        languages.sort();
        languages.dedup();
        let deprecations = module.manifest().deprecations;
        ModuleInfo {
            name: name.to_owned(),
            description: module.manifest().description.to_owned(),
            resources: module
                .registered()
                .mcp_resources
                .clone()
                .into_iter()
                .map(|resource| {
                    let resource = resource.qualify(name);
                    ModuleResource {
                        uri: resource.uri().to_owned(),
                        name: resource.name().to_owned(),
                        description: resource.description().to_owned(),
                        mime_type: resource.mime_type().to_owned(),
                        permissions: resource
                            .permission()
                            .map(|permission| permission.name().to_owned())
                            .into_iter()
                            .collect(),
                    }
                })
                .collect(),
            prompts: module
                .registered()
                .prompts
                .clone()
                .into_iter()
                .map(|prompt| ModulePrompt {
                    name: format!("{name}.{}", prompt.name()),
                    description: prompt.description().to_owned(),
                    arguments: prompt
                        .arguments()
                        .iter()
                        .map(|argument| ModulePromptArgument {
                            name: argument.name.to_owned(),
                            description: argument.description.to_owned(),
                            required: argument.required,
                        })
                        .collect(),
                    tools: prompt
                        .uses_short()
                        .iter()
                        .map(|tool| format!("{name}.{tool}"))
                        .collect(),
                })
                .collect(),
            internal: INTERNAL.contains(&name),
            content: module.manifest().unstable.content.as_ref().map(content::ModuleContent::from),
            position: u32::try_from(position).unwrap_or(u32::MAX),
            permissions: module
                .manifest()
                .permissions
                .into_iter()
                .map(|permission| ModulePermission {
                    name: permission.name().to_owned(),
                    description: permission.description().to_owned(),
                    risk: permission.risk().as_str().to_owned(),
                })
                .collect(),
            events: module
                .manifest()
                .events
                .into_iter()
                .map(|event| ModuleEvent {
                    name: event.name().to_owned(),
                    description: event.description().to_owned(),
                    stream_permission: event
                        .stream_permission()
                        .map(|permission| permission.name().to_owned()),
                    stream_audience: event.stream_permission().is_some() && event.has_audience(),
                    stream_recipient: event.is_for_recipient(),
                    personal_permission: event
                        .personal_permission()
                        .map(|permission| permission.name().to_owned()),
                })
                .collect(),
            subscriptions: module
                .registered()
                .subscriptions
                .clone()
                .iter()
                .map(|subscription| subscription.event().to_owned())
                .collect(),
            jobs: module
                .registered()
                .jobs
                .clone()
                .iter()
                .map(|job| job.kind().to_owned())
                .collect(),
            schedules: module
                .manifest()
                .schedules
                .into_iter()
                .map(|schedule| {
                    let (daily_at, time_zone) = schedule.local_time().unzip();
                    ModuleSchedule {
                        name: schedule.name.to_owned(),
                        kind: schedule.kind.to_owned(),
                        every_seconds: schedule.every.as_secs(),
                        daily_at,
                        time_zone,
                        each_tenant: schedule.is_for_each_tenant(),
                    }
                })
                .collect(),
            tools: module
                .registered()
                .tools
                .clone()
                .into_iter()
                .map(|tool| {
                    let tool = tool.qualify(name);
                    ModuleTool {
                        name: tool.name().to_owned(),
                        description: tool.description().to_owned(),
                        permissions: tool
                            .permissions()
                            .map(|permission| permission.name().to_owned())
                            .collect(),
                        also_requires: tool
                            .also_required()
                            .iter()
                            .map(|permission| permission.name().to_owned())
                            .collect(),
                        read_only: tool.is_read_only(),
                        destructive: tool.is_destructive(),
                        deprecation: deprecations
                            .iter()
                            .find(|deprecation| {
                                deprecation
                                    .tool
                                    .is_some_and(|short| tool.name() == format!("{name}.{short}"))
                            })
                            .map(|deprecation| ModuleToolDeprecation {
                                since: deprecation.since.to_owned(),
                                sunset: deprecation.sunset.map(str::to_owned),
                                successor: deprecation
                                    .successor
                                    .map(|successor| format!("{name}.{successor}")),
                            }),
                    }
                })
                .collect(),
            deprecations: deprecations
                .iter()
                .filter(|deprecation| !deprecation.is_tool())
                .map(|deprecation| ModuleDeprecation {
                    method: deprecation.method.to_string(),
                    path: format!("{}/{name}{}", crate::http::API_PREFIX, deprecation.path),
                    since: deprecation.since.to_owned(),
                    sunset: deprecation.sunset.map(str::to_owned),
                    successor: deprecation.successor.map(str::to_owned),
                })
                .collect(),
            languages,
            migrations: migrations
                .into_iter()
                .map(|name| ModuleMigration { name, applied: None })
                .collect(),
            features: module
                .manifest()
                .features
                .into_iter()
                .map(|feature| ModuleFeature {
                    key: feature.key().to_owned(),
                    description: feature.description().to_owned(),
                })
                .collect(),
            limits: module
                .manifest()
                .limits
                .into_iter()
                .map(|limit| {
                    let kind = limit.kind();
                    ModuleLimit {
                        key: limit.key().to_owned(),
                        description: limit.description().to_owned(),
                        kind: kind.as_str().to_owned(),
                        unit: match kind {
                            crate::entitlement::LimitKind::Amount { unit } => Some(unit.to_owned()),
                            _ => None,
                        },
                        period: match kind {
                            crate::entitlement::LimitKind::Metered { .. } => {
                                Some("month".to_owned())
                            }
                            _ => None,
                        },
                        parts: limit.parts().map(str::to_owned),
                    }
                })
                .collect(),
            always_enabled: false,
            requires: Vec::new(),
            stability: module.manifest().stability.as_str().to_owned(),
        }
    }
}
