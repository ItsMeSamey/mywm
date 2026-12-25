//! Positive explicit floating resize constraints, independent of tiling.
//! Client min/max hints are committed per surface, never inferred from app
//! name or used to force an initial natural-size dialog configure.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct SizeLimits {
    min: [i32;2],
    max: [i32;2],
}
impl SizeLimits {
    pub(crate) const UNBOUNDED: Self=Self{min:[1,1],max:[i32::MAX;2]};
    pub(crate) fn from_client(min:[i32;2],max:[i32;2])->Option<Self>{
        if min.into_iter().chain(max).any(|v|v<0){return None;}
        let min=min.map(|v|v.max(1));
        let max=max.map(|v|if v==0{i32::MAX}else{v});
        (min[0]<=max[0]&&min[1]<=max[1]).then_some(Self{min,max})
    }
    pub(crate) fn intersect(self,other:Self)->Option<Self>{
        let min=[self.min[0].max(other.min[0]),self.min[1].max(other.min[1])];
        let max=[self.max[0].min(other.max[0]),self.max[1].min(other.max[1])];
        (min[0]<=max[0]&&min[1]<=max[1]).then_some(Self{min,max})
    }
    pub(crate) fn clamp(self,requested:[i32;2])->[i32;2]{
        [requested[0].clamp(self.min[0],self.max[0]),requested[1].clamp(self.min[1],self.max[1])]
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn fixed_dialog_overrides_compositor_resize_floor_and_upper_bound(){
        let fixed=SizeLimits::from_client([48,40],[48,40]).unwrap();
        assert_eq!(fixed.clamp([96,64]),[48,40]);
        assert_eq!(fixed.clamp([4000,3000]),[48,40]);
        assert_eq!(fixed.clamp([1,1]),[48,40]);
    }
    #[test]
    fn coherent_group_has_one_common_size_for_all_members(){
        let a=SizeLimits::from_client([200,100],[800,500]).unwrap();
        let b=SizeLimits::from_client([300,80],[600,0]).unwrap();
        let common=SizeLimits::UNBOUNDED.intersect(a).unwrap().intersect(b).unwrap();
        assert_eq!(common.clamp([100,900]),[300,500]);
        assert_eq!(common.clamp([450,200]),[450,200]);
        assert_eq!(a.intersect(b),b.intersect(a));
    }
    #[test]
    fn incompatible_group_never_generates_a_forced_size(){
        let a=SizeLimits::from_client([200,100],[200,100]).unwrap();
        let b=SizeLimits::from_client([300,100],[300,100]).unwrap();
        assert!(a.intersect(b).is_none());
        assert!(b.intersect(a).is_none());
        assert!(SizeLimits::from_client([300,100],[200,100]).is_none());
        assert!(SizeLimits::from_client([-1,0],[0,0]).is_none());
        assert_eq!(SizeLimits::from_client([0,0],[0,0]).unwrap().clamp([0,-4]),[1,1]);
    }
}
