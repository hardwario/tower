//! Who gets a message: rmqtt's own router, but one copy for each client.
//!
//! rmqtt sends a client of MQTT 3.1.1 a message once for every subscription of its that matches, which the
//! standard allows. Node-RED, for which all its flows are one client, hands each copy to every block whose
//! topic matches: with one block on `event/#` and another on `event/button`, each saw a click twice. So a
//! client gets one copy here, with the highest QoS of its subscriptions. To a client of MQTT 5 rmqtt does
//! that by itself.

use std::collections::HashSet;

use rmqtt::Result;
use rmqtt::context::ServerContext;
use rmqtt::router::{DefaultRouter, Router};
use rmqtt::types::{
    AllRelationsMap, ClientId, Id, NodeId, Route, SubRelations, SubRelationsMap, SubsSearchParams,
    SubsSearchResult, SubscriptionOptions, TopicName,
};
use rmqtt::utils::Counter;

pub struct OneCopy(DefaultRouter);

impl OneCopy {
    pub fn new(context: &ServerContext) -> Self {
        Self(DefaultRouter::new(Some(context.clone())))
    }
}

/// Of the subscriptions of one client, the one with the highest QoS. (A shared one, `$share/...`, would be
/// a delivery of its own; this broker offers none.)
fn one_each(relations: &mut SubRelations) {
    relations.sort_by_key(|(_, _, options, _, _)| std::cmp::Reverse(options.qos_value()));
    let mut seen: HashSet<ClientId> = HashSet::new();
    relations.retain(|(_, client, _, _, _)| seen.insert(client.clone()));
}

#[async_trait::async_trait]
impl Router for OneCopy {
    async fn matches(&self, id: Id, topic: &TopicName) -> Result<SubRelationsMap> {
        let mut nodes = self.0.matches(id, topic).await?;
        nodes.values_mut().for_each(one_each);
        Ok(nodes)
    }

    // The rest as it is.

    async fn add(&self, filter: &str, id: Id, options: SubscriptionOptions) -> Result<()> {
        self.0.add(filter, id, options).await
    }
    async fn remove(&self, filter: &str, id: Id) -> Result<bool> {
        self.0.remove(filter, id).await
    }
    async fn is_online(&self, node: NodeId, client: &str) -> bool {
        self.0.is_online(node, client).await
    }
    async fn gets(&self, limit: usize) -> Vec<Route> {
        self.0.gets(limit).await
    }
    async fn get(&self, topic: &str) -> Result<Vec<Route>> {
        self.0.get(topic).await
    }
    async fn query_subscriptions(&self, query: &SubsSearchParams) -> Vec<SubsSearchResult> {
        self.0.query_subscriptions(query).await
    }
    async fn topics_tree(&self) -> usize {
        self.0.topics_tree().await
    }
    fn topics(&self) -> Counter {
        self.0.topics()
    }
    fn routes(&self) -> Counter {
        self.0.routes()
    }
    fn merge_topics(&self, topics: &rmqtt::types::HashMap<NodeId, Counter>) -> Counter {
        self.0.merge_topics(topics)
    }
    fn merge_routes(&self, routes: &rmqtt::types::HashMap<NodeId, Counter>) -> Counter {
        self.0.merge_routes(routes)
    }
    async fn list_topics(&self, top: usize) -> Vec<String> {
        self.0.list_topics(top).await
    }
    async fn list_relations(&self, top: usize) -> Vec<serde_json::Value> {
        self.0.list_relations(top).await
    }
    fn relations(&self) -> &AllRelationsMap {
        self.0.relations()
    }
}
