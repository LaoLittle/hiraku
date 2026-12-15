use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub struct SaveGameData {
    #[prost(uint32, tag = "1")]
    pub version: u32,
    #[prost(string, tag = "2")]
    pub resume_script: String,
    #[prost(bytes = "vec", tag = "22")]
    pub execution_payload: Vec<u8>,
}
