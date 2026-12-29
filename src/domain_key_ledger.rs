/// Actual forwarded keys belong to the seat that received their press, not
/// whichever domain becomes visible later. Repeated physical presses must
/// not replace the recorded owner. Physical-device normalization remains
/// separate; the key value is its existing logical code after normalization.
pub(crate) struct ForwardedKeys<D>(std::collections::HashMap<u32,D>);
impl<D> Default for ForwardedKeys<D>{fn default()->Self{Self(std::collections::HashMap::new())}}
impl<D:Copy+Eq> ForwardedKeys<D> {
    pub(crate) fn insert(&mut self,key:u32,domain:D)->bool {
        match self.0.entry(key){std::collections::hash_map::Entry::Vacant(entry)=>{entry.insert(domain);true},_=>false}
    }
    pub(crate) fn contains(&self,key:&u32)->bool {self.0.contains_key(key)}
    pub(crate) fn take_owner(&mut self,key:&u32)->Option<D> {self.0.remove(key)}
    pub(crate) fn remove(&mut self,key:&u32)->bool{self.take_owner(key).is_some()}
    pub(crate) fn clear(&mut self){self.0.clear();}
    pub(crate) fn owner(&self,key:&u32)->Option<D>{self.0.get(key).copied()}
    /// Domain teardown removes only its own keys; the caller retires the
    /// actual keyboard stream and suppresses later physical orphan releases.
    pub(crate) fn retire_domain(&mut self,domain:D)->Vec<u32>{
        let mut keys=Vec::new();self.0.retain(|key,owner|{if *owner==domain{keys.push(*key);false}else{true}});keys
    }
}

#[cfg(test)]
mod tests {
    use super::ForwardedKeys;
    #[test]
    fn press_release_domain_never_changes_on_switch_or_repeat(){
        let mut keys=ForwardedKeys::<u16>::default();
        assert!(keys.insert(38,1));assert!(!keys.insert(38,2));assert_eq!(keys.owner(&38),Some(1));
        assert!(keys.insert(39,2));assert_eq!(keys.take_owner(&38),Some(1));assert_eq!(keys.take_owner(&38),None);
        assert_eq!(keys.take_owner(&39),Some(2));
    }
    #[test]
    fn disconnect_retires_only_original_domain_press_stream(){
        let mut keys=ForwardedKeys::<u16>::default();
        keys.insert(38,1);keys.insert(39,2);keys.insert(40,1);
        let mut retired=keys.retire_domain(1);retired.sort_unstable();assert_eq!(retired,[38,40]);
        assert_eq!(keys.take_owner(&38),None);assert_eq!(keys.take_owner(&39),Some(2));
    }
}
